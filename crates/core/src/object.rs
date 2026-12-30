//! Kubernetes objects as Bicuspid sees them. Everything enters through `parse_*`,
//! which also hides secrets, so no later code can show one.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{LazyLock, OnceLock},
};

use anyhow::{Context, Result};
use regex_lite::{Captures, Regex};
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
        Ok(Self::from_values(Self::documents(text)?))
    }

    fn documents(text: &str) -> Result<Vec<Value>> {
        serde_saphyr::from_multiple(text)
            .map_err(|error| anyhow::anyhow!("{error}"))
            .context("マニフェストを YAML として読めません")
    }

    /// What `helm template` prints: the release, and the hooks around it.
    pub fn parse_rendered(text: &str) -> Result<(Self, Self)> {
        let documents = Self::documents(text)?;
        let (hooks, release) = documents
            .into_iter()
            .partition(|value| value["metadata"]["annotations"]["helm.sh/hook"].is_string());
        Ok((Self::from_values(release), Self::from_values(hooks)))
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
                    hide_secrets(&mut value);
                    Some((id, value))
                })
                .collect(),
        )
    }

    /// Without what Helm did not write for this release.
    pub fn of_release(mut self, release: &str) -> Self {
        self.0.retain(|_, value| {
            value["metadata"]["annotations"]["meta.helm.sh/release-name"] == release
        });
        self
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

    /// The same for the same content, in every process. Hidden values count as
    /// equal, because their marks mean something in one process only, and so do
    /// Secrets, which a chart may make anew each time.
    pub fn fingerprint(&self) -> String {
        static MARK: LazyLock<Regex> = LazyLock::new(|| regex("‹非表示:[^›]*›"));
        let mut hash = Sha256::new();
        for (id, value) in self.0.iter().filter(|(id, _)| id.kind != "Secret") {
            hash.update(format!(
                "{id}\n{}\n",
                MARK.replace_all(&value.to_string(), "")
            ));
        }
        crate::collect::hex(&hash.finalize())
    }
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
        r"(?i)(secret|token|passw(or)?d|passphrase|pass$|(^|[-_.])pass[-_.]|pwd|credential|[-_]creds?$|(private|api|access|stream|signing|encryption|session|master|license|hmac|jwt|service[-_]?account)[-_]?key|[-_](key|auth|dsn|pat|sas|salt|pin|pw|script|user[-_]data)$|connection[-_]?string|authorization|webhook|cookie)",
    )
});
/// Names that match `SENSITIVE_NAME` but hold a reference, a path or a number.
/// The keys are those of Kubernetes and the chart, as they are written there:
/// an `AUTH_SECRET` in the environment is a secret.
static HARMLESS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(^|\.)(secretName|secretRef|secretKeyRef|existingSecret|authSecret|envFromSecret|automountServiceAccountToken|asr-identity-token)$|(?i:([-_.]|token)(ttl|expir[a-z]*)([-_]?(in|at|ms|secs?|seconds|minutes|hours|days))?$|token[-_]?(file|path)$|_file$|_path$|tls[-_]key$)",
    )
});
/// Environment variables hold whatever a team puts there, under any name. Only
/// what these names end in is known to be a setting; the rest stays hidden.
static SETTING_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(^|[-_.])(host|hostname|port|url|uri|endpoint|addr|address|dir|path|file|bucket|database|db|table|topic|queue|cluster|project|region|zones?|env|environment|name|namespace|user|username|id|index|version|tag|level|log|mode|format|type|types|kind|sources|connections|features?|origins?|enabled?|disabled?|management|timeout|interval|period|delay|ttl|ms|secs?|seconds|minutes|hours|days|bytes|kb|mb|gb|size|count|limit|min|max|hops|retries|concurrency|workers|threads|replicas|rate|ratio|bitrate|fps|width|height|codec|lang|language|locale|model|tz|debug|verbose|backtrace|launcher|listen|bind|part)$",
    )
});
/// What well-known services hand out, wherever it turns up.
static KNOWN_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}|xox[abeprs]-[A-Za-z0-9-]{10,}|AKIA[A-Z0-9]{12,}|AIza[A-Za-z0-9_-]{30,}|ya29\.[A-Za-z0-9_-]{10,}|hooks\.slack\.com/services/[A-Za-z0-9/_-]+|api/webhooks/\d+/[A-Za-z0-9_-]+)",
    )
});
static BEARER: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(bearer|basic) +([A-Za-z0-9._~+/=-]{8,})"));
static JWT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*"));
static URL_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"([a-zA-Z][a-zA-Z0-9+.-]*://)([^/\s:@]*):([^/\s@]+)@"));
static QUERY: LazyLock<Regex> = LazyLock::new(|| regex(r#"([?&;#])([^=&;#\s]+)=([^&;\s"'#]+)"#));
/// What an argument may hold without its name saying so: a number, a path, an
/// address or a variable.
static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^(\d{1,9}(\.\d+)?[a-zA-Z%]{0,2}|true|false|/[\w./-]*|(localhost|[\w-]+(\.[\w-]+)+)?:\d{1,5}|\$\([\w]+\))$",
    )
});
/// `cache.shop.svc:6379`. A word before a number alone could be a password.
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"^([a-z0-9-]+(\.[a-z0-9-]+)+:\d{1,5}|[a-z0-9-]+(\.[a-z0-9-]+)*\.svc(\.[a-z0-9-]+)*)$")
});
/// `NAME=value` and `name: value`, in a URL, a script or a message.
static ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"([A-Za-z0-9_.-]+)(["']? *[=:] *["']?)([^\s"'&;,]+)"#));
/// The name of an argument on its own. `-----BEGIN` and `--token x` are not one.
static FLAG: LazyLock<Regex> = LazyLock::new(|| regex(r"^--?([A-Za-z0-9][\w.-]*)?$"));
/// The name of a file whose format is not read here.
static OTHER_FILE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\.(xml|conf|cnf|cfg|config|ini|toml|properties|env|sh|py|js|lua|sql|txt|key|pem)$")
});
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----")
});

pub(crate) fn is_sensitive_name(name: &str) -> bool {
    SENSITIVE_NAME.is_match(name) && !HARMLESS_NAME.is_match(name)
}

/// The same for a name that may be a path, as `--set` takes it.
pub(crate) fn hides(name: &str) -> bool {
    let is_variable = name.split('.').rev().skip(1).any(is_environment);
    is_sensitive_name(name) || is_variable && !SETTING_NAME.is_match(name)
}

fn is_environment(key: &str) -> bool {
    matches!(
        key,
        "env"
            | "extraEnv"
            | "env_variables"
            | "environment_variables"
            | "build_environment_variables"
    )
}

fn hide_environment(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (name, entry) in map.iter_mut() {
                hide_variable(name, entry);
            }
        }
        Value::Array(items) => {
            for item in items {
                let name = item["name"].as_str().map(str::to_owned);
                match (name, item.get_mut("value")) {
                    (Some(name), Some(entry)) => hide_variable(&name, entry),
                    _ => hide_in(item),
                }
            }
        }
        other => hide_in(other),
    }
}

fn hide_variable(name: &str, value: &mut Value) {
    let text = match value {
        Value::Null | Value::Bool(_) => return,
        Value::Array(_) | Value::Object(_) => return hide_in(value),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
    };
    let says_nothing =
        matches!(text.as_str(), "" | "true" | "false" | "on" | "off") || ADDRESS.is_match(&text);
    if is_sensitive_name(name) && !text.is_empty() {
        *value = Value::String(mark(&text));
    } else if says_nothing || SETTING_NAME.is_match(name) {
        hide_in(value);
    } else {
        *value = Value::String(only_where(&text));
    }
}

/// Where a URL leads is what the rules and the operator need. The rest of it,
/// and any other text, may be a secret.
fn only_where(text: &str) -> String {
    let Some((scheme, rest)) = text.split_once("://") else {
        return mark(text);
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (format!("{}@", mark(user)), host),
        None => (String::new(), authority),
    };
    match path.strip_prefix('/').unwrap_or(path) {
        "" => format!("{scheme}://{user}{host}{path}"),
        path => format!("{scheme}://{user}{host}/{}", mark(path)),
    }
}

fn hide_secrets(value: &mut Value) {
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
            let named_secret = map.get("name").and_then(Value::as_str).is_some_and(hides);
            let is_secret = map.get("kind").is_some_and(|kind| kind == "Secret");
            for (key, entry) in map.iter_mut() {
                if is_secret
                    && matches!(key.as_str(), "data" | "stringData")
                    && let Value::Object(entries) = entry
                {
                    entries.values_mut().for_each(hide_value);
                    continue;
                }
                if is_environment(key) {
                    hide_environment(entry);
                    continue;
                }
                let hide = (named_secret && key == "value") || is_sensitive_name(key);
                // What an operator has to read, however many lines it has.
                let is_prose = matches!(key.as_str(), "description" | "query" | "definition_body");
                match entry {
                    Value::String(text) if is_prose => *text = hide_text(text),
                    Value::String(text) if hide && !text.is_empty() => *text = mark(text),
                    Value::String(text) if OTHER_FILE.is_match(key) && !text.is_empty() => {
                        *text = hide_document(text).unwrap_or_else(|| mark(text));
                    }
                    Value::Number(number) if hide => {
                        *entry = Value::String(mark(&number.to_string()))
                    }
                    Value::Array(items) if hide => {
                        for item in items {
                            if item.is_string() || item.is_number() {
                                hide_value(item);
                            } else {
                                hide_in(item);
                            }
                        }
                    }
                    _ => hide_in(entry),
                }
            }
        }
        Value::Array(items) => {
            // The flag before, `--auth-token VALUE`. Empty when it has its value:
            // what follows has no name that says it is a setting.
            let mut flag: Option<String> = None;
            for item in items.iter_mut() {
                let Value::String(text) = item else {
                    hide_in(item);
                    continue;
                };
                if !text.starts_with('-') {
                    // Before the first flag are the program and its subcommand.
                    *text = match &flag {
                        Some(name) => hide_argument(name, text),
                        None => hide_data(text),
                    };
                    flag = flag.map(|_| String::new());
                    continue;
                }
                let (name, value) = match text.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (text.as_str(), None),
                };
                // `-pVALUE`, as database clients take it.
                let is_password = name.starts_with("-p") && name.len() > 2 && !names_setting(name);
                let mut next = String::new();
                if !FLAG.is_match(name) || is_password {
                    *text = mark(text);
                } else if let Some(value) = value {
                    *text = format!("{name}={}", hide_argument(name, value));
                } else {
                    next = name.to_owned();
                }
                flag = Some(next);
            }
        }
        Value::String(text) => *text = hide_data(text),
        _ => {}
    }
}

/// With its dashes, so that a bare `--key` counts.
fn is_sensitive_flag(flag: &str) -> bool {
    SENSITIVE_NAME.is_match(flag) && !HARMLESS_NAME.is_match(flag.trim_start_matches('-'))
}

fn names_setting(flag: &str) -> bool {
    let name = flag.trim_start_matches('-');
    !is_sensitive_flag(flag) && (SETTING_NAME.is_match(name) || HARMLESS_NAME.is_match(name))
}

/// It takes no value, so the word after it is something else.
fn is_switch(flag: &str) -> bool {
    ["verbose", "debug", "enabled", "disabled"]
        .iter()
        .any(|word| flag.ends_with(word))
}

/// Like an environment variable, a flag can have any name.
fn hide_argument(flag: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else if is_sensitive_flag(flag) {
        mark(value)
    } else if PLAIN.is_match(value) {
        value.to_owned()
    } else if names_setting(flag) && !is_switch(flag) {
        hide_data(value)
    } else {
        only_where(value)
    }
}

/// Hides what looks like a secret in a value. A script or a file in a format
/// that is not read here is hidden as a whole: it can hold a secret anywhere.
pub(crate) fn hide_data(text: &str) -> String {
    if let Some(shown) = hide_document(text) {
        return shown;
    }
    let start = text.trim_start();
    if text.trim_end().contains('\n') || start.starts_with('<') || start.starts_with("#!") {
        return mark(text);
    }
    hide_text(text)
}

/// The same for a text that is JSON or YAML.
fn hide_document(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(mut nested) = serde_json::from_str::<Value>(text)
    {
        hide_in(&mut nested);
        return Some(nested.to_string());
    }
    if text.trim_end().contains('\n')
        && text.contains(':')
        && let Ok(nested) = serde_saphyr::from_str::<Value>(text)
        && nested.is_object()
    {
        let mut hidden = nested.clone();
        hide_in(&mut hidden);
        return Some(if hidden == nested {
            hide_words(text)
        } else {
            // Without the comments, which may repeat the secret.
            serde_saphyr::to_string(&hidden).unwrap_or_else(|_| hidden.to_string())
        });
    }
    None
}

/// Hides what looks like a secret in a message, which may hold JSON or YAML.
pub(crate) fn hide_text(text: &str) -> String {
    hide_document(text).unwrap_or_else(|| hide_words(text))
}

fn hide_words(text: &str) -> String {
    // Most texts hold none of these, and the patterns are slow.
    let mut text = text.to_owned();
    let mut replace = |sign: &[&str], pattern: &Regex, hide: fn(&Captures) -> String| {
        if sign.iter().any(|sign| text.contains(sign)) {
            text = pattern.replace_all(&text, hide).into_owned();
        }
    };
    replace(&["-----BEGIN"], &PEM, |found| mark(&found[0]));
    replace(&["eyJ"], &JWT, |found| mark(&found[0]));
    replace(&["_", "-", "AKIA", "AIza", "hook"], &KNOWN_TOKEN, |found| {
        mark(&found[0])
    });
    replace(&[" "], &BEARER, |found| {
        format!("{} {}", &found[1], mark(&found[2]))
    });
    replace(&["://"], &URL_PASSWORD, |found| {
        format!("{}{}:{}@", &found[1], &found[2], mark(&found[3]))
    });
    replace(&["?", ";", "#"], &QUERY, |found| {
        let value = &found[3];
        if names_setting(&found[2]) || value.contains(HIDDEN) {
            found[0].to_owned()
        } else {
            format!("{}{}={}", &found[1], &found[2], mark(value))
        }
    });
    if text.contains(['=', ':']) {
        text = hide_assignments(&text);
    }
    text
}

fn hide_assignments(text: &str) -> String {
    let hide = |found: &Captures| {
        let (name, sign, value) = (&found[1], &found[2], &found[3]);
        let lower = name.to_ascii_lowercase();
        let hides =
            is_sensitive_name(name) || lower.ends_with("sig") || lower.ends_with("signature");
        // Another pattern has been here, or it is a URL.
        if hides && !value.contains(HIDDEN) && !value.starts_with("//") {
            format!("{name}{sign}{}", mark(value))
        } else {
            // `url = token=…`
            format!("{name}{sign}{}", hide_assignments(value))
        }
    };
    ASSIGNMENT.replace_all(text, hide).into_owned()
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

    /// Chart values travel as YAML in a plan, and settings files in a ConfigMap.
    #[test]
    fn no_secret_survives_in_a_text() {
        for text in [
            "auth:\n  password: hunter2\nvts:\n  env:\n    PARTNER_CODE: hunter2\n    LOG_LEVEL: debug\n",
            "# LOG_LEVEL: debug\napiTokens:\n  - hunter2\n  - hunter2\n# password: hunter2\nLOG_LEVEL: debug\n",
            "apiVersion: v1\nkind: Secret\ndata:\n  LOG_LEVEL: debug\n  a: hunter2\n",
            "{{ template }}\npassword: hunter2\nLOG_LEVEL: debug\n",
            "API_TOKEN=hunter2 DB_PASS='hunter2' ./start --log LOG_LEVEL=debug",
            "error: bad request https://x.example/a?LOG_LEVEL=debug&token=hunter2",
            "https://x.example/a?LOG_LEVEL=debug;jsessionid=hunter2#code=hunter2",
            "LOG_LEVEL=debug https://discord.com/api/webhooks/123/hunter2",
            "LOG_LEVEL = debug, secret_access_key = hunter2, api_token:  'hunter2'",
            "LOG_LEVEL = token=hunter2 url : https://x.example/password=hunter2",
        ] {
            let shown = hide_text(text);
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(shown.contains("LOG_LEVEL"), "{shown}");
            assert_eq!(hide_text(&shown), shown);
        }
        // Without a secret nothing is rewritten.
        for text in [
            "# a comment\na:   1\nb: x\n",
            "couldn't find key token in Secret moqt/x",
            "ghcr.io/acme/webhooks/server-image:1.0",
        ] {
            assert_eq!(hide_text(text), text);
        }
    }

    /// What is in there can only be guessed, so nothing of it is shown.
    #[test]
    fn a_file_in_another_format_is_hidden_as_a_whole() {
        let xml = "<clickhouse>\n <secret_access_key>hunter1</secret_access_key>\n</clickhouse>\n";
        let mut data = serde_json::json!({
            "storage.xml": xml,
            "one-line.xml": "<a><secret_access_key>hunter2</secret_access_key></a>",
            "users.ini": "[default]\nkey = hunter3\n",
            "run.sh": "#!/bin/sh -c 'mysql -phunter4'",
            "one-line.conf": "requirepass hunter7",
            "certificates": ["-----BEGIN PRIVATE KEY-----\nhunter8\n-----END PRIVATE KEY-----"],
            "startup-script": "curl -u admin:hunter5 https://example.com",
            "metadata": {"user-data": "REDIS_PW=hunter6 ./run"},
            "note": "一行の説明",
        });
        let before = data.clone();
        hide_in(&mut data);
        let shown = data.to_string();
        assert!(!shown.contains("hunter"), "{shown}");
        assert!(shown.contains("一行の説明"), "{shown}");
        // A change still shows.
        let mut other = before;
        other["storage.xml"] = xml.replace("hunter1", "hunter9").into();
        hide_in(&mut other);
        assert_ne!(other["storage.xml"], data["storage.xml"]);
        assert_eq!(other["users.ini"], data["users.ini"]);
    }

    #[test]
    fn an_argument_is_only_shown_when_it_is_known_to_be_a_setting() {
        let mut args = serde_json::json!([
            "serve",
            "--key",
            "hunter1",
            "-p",
            "hunter2",
            "-phunter3",
            "--partner=hunter4",
            "--pin",
            "123456",
            "--auth",
            "admin:12345",
            "-c",
            "exec x --code hunter5",
            "--hook",
            "https://cb.example.com/hunter6",
            "--callback-url",
            "https://cb.example.com/hook?key=hunter7&auth=hunter8&limit=5",
            "--listen",
            "0.0.0.0:8096",
            "--launcher",
            "kubernetes",
            "--port=443",
            "--tls-key=/etc/tls/tls.key",
            "--composite-job",
            "/etc/recorder/composite-job.json",
            "--asr-identity-token",
            "--wired",
            "--drain",
            "30s",
            "--host",
            "$(POD_IP)",
            "hunter9",
            "--verbose",
            "hunter13",
            "--token hunter10",
            "--token hunter11=x",
            "--",
            "hunter12",
        ]);
        hide_in(&mut args);
        let shown = args.to_string();
        for hidden in ["hunter", "123456", "12345"] {
            assert!(!shown.contains(hidden), "{hidden}: {shown}");
        }
        for kept in [
            "serve",
            "cb.example.com",
            "limit=5",
            "0.0.0.0:8096",
            "kubernetes",
            "--port=443",
            "--tls-key=/etc/tls/tls.key",
            "composite-job.json",
            "--wired",
            "30s",
            "$(POD_IP)",
        ] {
            assert!(shown.contains(kept), "{kept}: {shown}");
        }
        let again = args.clone();
        hide_in(&mut args);
        assert_eq!(args, again);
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

    /// Nobody can list every name a team gives its secrets.
    #[test]
    fn a_variable_is_only_shown_when_its_name_says_it_is_a_setting() {
        let yaml = r#"
kind: Deployment
metadata: {name: d}
spec:
  template:
    spec:
      containers:
        - env:
            - {name: SETTLEMENT_API_KEY, value: hunter1}
            - {name: SHUTTLE_TOKEN, value: hunter2}
            - {name: DB_PASS, value: hunter3}
            - {name: MYSQL_PWD, value: hunter4}
            - {name: PARTNER_CODE, value: hunter5}
            - {name: NOTIFY, value: "https://user:hunter6@hooks.example.com/hunter7?x=hunter8"}
            - {name: UPLOAD_URL, value: "https://store.example.com/a?part=b&X-Api-Key=hunter9&X-Goog-Signature=hunter10"}
            - {name: BOT_RELAY, value: "https://relay-0.example.com:443"}
            - {name: LOG_LEVEL, value: debug}
            - {name: RELAY_PUBLIC_HOST, value: "relay-$(POD_INDEX).example.com:443"}
            - {name: RELAY_DRAIN_TIMEOUT_SECS, value: "30"}
            - {name: AUTH_MAX_TOKEN_TTL_SECONDS, value: "3600"}
            - {name: FEATURE_X, value: "true"}
            - {name: FROM, valueFrom: {secretKeyRef: {name: shared, key: a}}}
"#;
        let set = ManifestSet::parse_yaml(yaml).unwrap();
        let shown = serde_json::to_string(&set).unwrap();
        assert!(!shown.contains("hunter"), "{shown}");
        for kept in [
            "@hooks.example.com/",
            r#""https://relay-0.example.com:443""#,
            "part=b",
            "debug",
            "relay-$(POD_INDEX).example.com:443",
            r#""30""#,
            "3600",
            r#""true""#,
            "shared",
        ] {
            assert!(shown.contains(kept), "{kept}: {shown}");
        }
        assert_eq!(serde_json::from_str::<ManifestSet>(&shown).unwrap(), set);
        assert!(hides("vts.env.PARTNER_CODE") && hides("vts.env.DB_PASS"));
        assert!(!hides("vts.env.LOG_LEVEL") && !hides("vts.replicas"));
    }
}
