//! `bicuspid.toml`: the environments a team works on, shared through its repository.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "bicuspid.toml";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    #[serde(default, rename = "environment")]
    pub environments: Vec<Environment>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    /// Shown in red, so nobody takes it for a test environment.
    #[serde(default)]
    pub production: bool,
    pub context: String,
    /// The API server `context` has to point at.
    #[serde(default)]
    pub server: Option<String>,
    pub namespace: String,
    pub release: String,
    pub chart: PathBuf,
    #[serde(default)]
    pub values: Vec<PathBuf>,
    #[serde(default)]
    pub load: Option<LoadSource>,
    #[serde(default)]
    pub terraform: Option<Terraform>,
}

/// Where the number that says how much each Pod carries comes from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case", deny_unknown_fields)]
pub enum LoadSource {
    /// A query to Prometheus through the API server, which needs
    /// `services/proxy`.
    Prometheus {
        /// What the number counts, such as 接続.
        name: String,
        /// `NAMESPACE/NAME:PORT`.
        service: String,
        /// Its result has one number for each label `pod`.
        query: String,
        /// Something that passes, such as requests per second. Otherwise the
        /// Pod holds what is counted, such as connections, until it stops.
        #[serde(default)]
        rate: bool,
    },
    /// The relays of moq-wasm write their sessions into Redis. Read with
    /// `redis-cli EVAL_RO` through `kubectl exec`, which needs `pods/exec`.
    MoqWasm,
}

impl LoadSource {
    pub fn name(&self) -> &str {
        match self {
            Self::Prometheus { name, .. } => name,
            Self::MoqWasm => "セッション",
        }
    }

    pub fn is_rate(&self) -> bool {
        matches!(self, Self::Prometheus { rate: true, .. })
    }
}

/// `NAMESPACE/NAME:PORT` in its parts.
pub(crate) fn service_parts(service: &str) -> Option<(&str, &str, &str)> {
    let (namespace, rest) = service.split_once('/')?;
    let (name, port) = rest.split_once(':')?;
    let is_name = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    [namespace, name, port]
        .into_iter()
        .all(is_name)
        .then_some((namespace, name, port))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terraform {
    /// The initialized working directory `terraform show` runs in.
    pub dir: PathBuf,
    /// A plan of `terraform plan -out`, or its JSON.
    #[serde(default)]
    pub plan: Option<PathBuf>,
    /// Where `terraform apply -json` is written while it runs.
    #[serde(default)]
    pub log: Option<PathBuf>,
}

impl Environment {
    pub fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }
}

/// Without `..`, which nobody wants to read in a command. A path that does not
/// exist is reported once it is needed.
fn without_dots(path: &Path) -> PathBuf {
    if let Ok(path) = std::fs::canonicalize(path) {
        return path;
    }
    match (path.parent(), path.components().next_back()) {
        (Some(parent), Some(Component::Normal(name))) => without_dots(parent).join(name),
        (Some(parent), Some(Component::ParentDir)) => {
            let mut path = without_dots(parent);
            path.pop();
            path
        }
        _ => path.to_owned(),
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("設定ファイル {} を開けません", path.display()))?;
        let base = std::path::absolute(path)?;
        Self::parse(&text, base.parent().unwrap_or(Path::new("/")))
            .with_context(|| format!("設定ファイル {} に誤りがあります", path.display()))
    }

    /// Paths in the file are relative to the file.
    fn parse(text: &str, base: &Path) -> Result<Self> {
        let mut config: Self = toml::from_str(text)?;
        ensure!(
            config.schema == 1,
            "schema は 1 だけに対応しています（{} でした）",
            config.schema
        );
        ensure!(
            !config.environments.is_empty(),
            "[[environment]] が 1 つもありません"
        );
        let mut names = std::collections::BTreeSet::new();
        for environment in &mut config.environments {
            let name = &environment.name;
            ensure!(
                names.insert(name.clone()),
                "environment の name が重複しています: {name}"
            );
            for (field, value) in [
                ("name", name),
                ("context", &environment.context),
                ("namespace", &environment.namespace),
                ("release", &environment.release),
            ] {
                ensure!(!value.trim().is_empty(), "{name}: {field} が空です");
                // It becomes a command line argument.
                ensure!(
                    !value.starts_with('-'),
                    "{name}: {field} は - で始められません"
                );
            }
            if let Some(LoadSource::Prometheus { service, .. }) = &environment.load {
                ensure!(
                    service_parts(service).is_some(),
                    "{name}: load の service は NAMESPACE/NAME:PORT の形で書きます（{service} でした）"
                );
            }
            let resolve = |path: &mut PathBuf| {
                *path = without_dots(&base.join(&*path));
            };
            resolve(&mut environment.chart);
            environment.values.iter_mut().for_each(resolve);
            if let Some(terraform) = &mut environment.terraform {
                resolve(&mut terraform.dir);
                terraform.plan.iter_mut().for_each(resolve);
                terraform.log.iter_mut().for_each(resolve);
            }
        }
        Ok(config)
    }

    /// The nearest `bicuspid.toml`, from `start` up to the root.
    pub fn find(start: &Path) -> Option<PathBuf> {
        start
            .ancestors()
            .map(|dir| dir.join(FILE_NAME))
            .find(|path| path.is_file())
    }

    pub fn environment(&self, name: Option<&str>) -> Result<&Environment> {
        let known = || {
            self.environments
                .iter()
                .map(|environment| environment.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match (name, self.environments.as_slice()) {
            (Some(name), environments) => environments
                .iter()
                .find(|environment| environment.name == name)
                .with_context(|| format!("環境 {name} は設定にありません（あるのは {}）", known())),
            (None, [only]) => Ok(only),
            // Never guess which environment is meant.
            (None, _) => anyhow::bail!("--env で環境を指定してください（{}）", known()),
        }
    }
}

pub const TEMPLATE: &str = r#"# Bicuspid の設定。チームのリポジトリに置いて共有します。
# パスはこのファイルからの相対パスです。
schema = 1

[[environment]]
name = "staging"
label = "ステージング"
context = "gke_PROJECT_REGION_CLUSTER"   # kubectl config get-contexts の NAME
namespace = "shop"
release = "shop"
chart = "charts/shop"
values = ["values/staging.yaml"]         # helm upgrade に渡すものをすべて、同じ順に

[[environment]]
name = "production"
label = "本番"
production = true
context = "gke_PROJECT_REGION_CLUSTER"
# server = "https://203.0.113.1"         # 書くと、別のクラスタへの接続を拒否します
namespace = "shop"
release = "shop"
chart = "charts/shop"
values = ["values/production.yaml"]

# Pod ごとの接続数を Prometheus から読むと、ライブで接続の移り変わりが見えます。
# [environment.load]
# source = "prometheus"
# name = "接続"
# service = "monitoring/prometheus-server:80"    # NAMESPACE/NAME:PORT
# query = "sum by (pod) (http_open_connections)" # pod ごとに 1 つの数になる式
# rate = false # リクエスト/秒のように、Pod が抱えない数なら true

# [environment.terraform]
# dir = "../infra/production"
# plan = "../infra/production/tfplan"        # terraform plan -out=tfplan
# log = "../infra/production/apply.jsonl"    # terraform apply -json tfplan | tee apply.jsonl
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_is_valid_and_paths_are_relative_to_it() {
        let config = Config::parse(TEMPLATE, Path::new("/team/ops")).unwrap();
        assert_eq!(
            config.environments[1].values,
            [Path::new("/team/ops/values/production.yaml")]
        );
        assert!(config.environments[1].production);
    }

    #[test]
    fn what_to_count_is_read_and_checked() {
        let load = |lines: &str| {
            let text = format!("{TEMPLATE}\n[environment.load]\n{lines}\n");
            Config::parse(&text, Path::new("/")).map(|config| config.environments[1].load.clone())
        };
        let prometheus = |service: &str| {
            load(&format!(
                "source = \"prometheus\"\nname = \"接続\"\nservice = \"{service}\"\nquery = \"x\""
            ))
        };
        assert_eq!(prometheus("mon/prom:80").unwrap().unwrap().name(), "接続");
        assert!(!prometheus("mon/prom:80").unwrap().unwrap().is_rate());
        assert!(prometheus("prom:80").is_err());
        assert!(prometheus("mon/prom:80/../../secrets").is_err());
        assert_eq!(
            load("source = \"moq-wasm\"").unwrap(),
            Some(LoadSource::MoqWasm)
        );
        assert!(load("source = \"guess\"").is_err());
        assert!(load("").is_err());
    }

    #[test]
    fn a_path_in_a_command_has_no_dots() {
        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().canonicalize().unwrap();
        std::fs::create_dir_all(real.join("infra/live")).unwrap();
        std::os::unix::fs::symlink(real.join("infra/live"), real.join("link")).unwrap();
        for (written, meant) in [
            ("link/../plan", "infra/plan"),
            ("new/../logs/apply.jsonl", "logs/apply.jsonl"),
            ("./infra/live/..", "infra"),
        ] {
            assert_eq!(without_dots(&real.join(written)), real.join(meant));
        }
    }

    #[test]
    fn an_ambiguous_environment_is_never_guessed() {
        let config = Config::parse(TEMPLATE, Path::new("/")).unwrap();
        assert!(config.environment(None).is_err());
        assert!(
            config
                .environment(Some("prod"))
                .unwrap_err()
                .to_string()
                .contains("production")
        );
        assert_eq!(
            config.environment(Some("staging")).unwrap().title(),
            "ステージング"
        );
    }

    #[test]
    fn mistakes_are_refused() {
        for (from, to) in [
            ("schema = 1", "schema = 2"),
            ("name = \"staging\"", "name = \"production\""),
            ("release = \"shop\"", "release = \"--post-renderer=x\""),
            ("production = true", "prodution = true"),
        ] {
            assert!(
                Config::parse(&TEMPLATE.replacen(from, to, 1), Path::new("/")).is_err(),
                "{to}"
            );
        }
    }
}
