//! `cutover.toml`: the environments a team works on, shared through its repository.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "cutover.toml";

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
    pub sessions: SessionSource,
    #[serde(default)]
    pub terraform: Option<Terraform>,
}

/// Where the number of client sessions comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionSource {
    /// Not read.
    #[default]
    None,
    /// `redis-cli EVAL_RO` through `kubectl exec`, which needs `pods/exec`.
    RedisExec,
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

    /// The nearest `cutover.toml`, from `start` up to the root.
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

pub const TEMPLATE: &str = r#"# Cutover の設定。チームのリポジトリに置いて共有します。
# パスはこのファイルからの相対パスです。
schema = 1

[[environment]]
name = "staging"
label = "ステージング"
context = "gke_PROJECT_REGION_CLUSTER"   # kubectl config get-contexts の NAME
namespace = "moqt"
release = "moqt"
chart = "../moq-wasm/deploy/helm/moq-wasm"
values = ["values/staging.yaml"]         # helm upgrade に渡すものをすべて、同じ順に

[[environment]]
name = "production"
label = "本番"
production = true
context = "gke_PROJECT_REGION_CLUSTER"
# server = "https://203.0.113.1"         # 書くと、別のクラスタへの接続を拒否します
namespace = "moqt"
release = "moqt"
chart = "../moq-wasm/deploy/helm/moq-wasm"
values = ["values/production.yaml"]
# sessions = "redis-exec"                # セッション数を Redis から読む（pods/exec 権限が必要）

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
            ("release = \"moqt\"", "release = \"--post-renderer=x\""),
            ("production = true", "prodution = true"),
        ] {
            assert!(
                Config::parse(&TEMPLATE.replacen(from, to, 1), Path::new("/")).is_err(),
                "{to}"
            );
        }
    }
}
