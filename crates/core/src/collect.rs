//! Reads one environment through `exec` into the types the rest works on.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    assess::{Assessment, Input, assess, hosts_to_probe, needed_secrets},
    config::{Environment, LoadSource, Terraform},
    exec::{Query, Target, Tools},
    live::{
        Count, Endpoint, Fetched, LiveState, Load, Node, Pod, Release, parse_prometheus,
        parse_registry,
    },
    object::ManifestSet,
    probe,
    review::{self, Review, Row, Tool},
    tf::{
        self,
        release::{self, ReleaseInputs},
    },
    topology::Topology,
};

/// What changes the release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// `helm upgrade` with these.
    Upgrade {
        chart: PathBuf,
        values: Vec<PathBuf>,
        #[serde(default)]
        set: Vec<String>,
    },
    /// The `helm_release` in a Terraform plan.
    Terraform { settings: Terraform, plan: PathBuf },
}

impl From<&Environment> for Change {
    fn from(environment: &Environment) -> Self {
        Self::Upgrade {
            chart: environment.chart.clone(),
            values: environment.values.clone(),
            set: Vec::new(),
        }
    }
}

impl Change {
    /// The `helm_release` of `plan`, or of the plan in the configuration.
    pub fn from_plan(environment: &Environment, plan: Option<&Path>) -> Result<Self> {
        let settings = environment.terraform()?.clone();
        let plan = std::path::absolute(settings.plan_file(plan)?)?;
        Ok(Self::Terraform { settings, plan })
    }
}

/// Everything `helm template` is given.
struct Rendering {
    chart: PathBuf,
    values: Vec<PathBuf>,
    set: Vec<(&'static str, String)>,
    inputs: Vec<InputDigest>,
    plan_has_more: bool,
    plan_is_latest: Option<Fetched<bool>>,
    _files: Option<ReleaseInputs>,
}

/// Everything one review rests on, with secrets already hidden. Saved to a file
/// it gives the same verdict on another machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub taken_at: Timestamp,
    pub place: Place,
    pub change: Change,
    /// SHA-256 of the chart, the values files or the plan.
    pub digests: Vec<InputDigest>,
    pub before: ManifestSet,
    pub after: ManifestSet,
    /// What Helm runs around the change.
    #[serde(default)]
    pub hooks: ManifestSet,
    pub live: Fetched<LiveState>,
    pub endpoints: BTreeMap<String, Fetched<Endpoint>>,
    #[serde(default = "no_secret_names")]
    pub secrets: Fetched<BTreeSet<String>>,
    /// The Terraform plan changes something besides the release.
    #[serde(default)]
    pub plan_has_more: bool,
    #[serde(default)]
    pub plan_is_latest: Option<Fetched<bool>>,
    /// Read just now, not opened from a file that anyone may have edited.
    #[serde(skip)]
    pub is_fresh: bool,
}

fn no_secret_names() -> Fetched<BTreeSet<String>> {
    Fetched::Unavailable("この確認には Secret の名前が入っていません".to_owned())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub environment: String,
    pub title: String,
    pub production: bool,
    pub context: String,
    pub server: String,
    pub namespace: String,
    pub release: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDigest {
    pub path: PathBuf,
    pub sha256: String,
}

const SNAPSHOT_SCHEMA: u32 = 2;

impl Snapshot {
    pub fn assess(&self) -> Assessment {
        assess(&Input {
            before: &self.before,
            after: &self.after,
            live: &self.live,
            endpoints: &self.endpoints,
            hooks: &self.hooks,
            secrets: &self.secrets,
            plan_is_latest: match (&self.change, &self.plan_is_latest) {
                (Change::Upgrade { .. }, _) => None,
                (Change::Terraform { .. }, Some(latest)) => Some(latest),
                (Change::Terraform { .. }, None) => Some(&tf::NOT_COMPARED),
            },
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let snapshot: Self =
            serde_json::from_str(text).context("スナップショットとして読めません")?;
        if snapshot.schema != SNAPSHOT_SCHEMA {
            bail!("このスナップショットは別のバージョンの Bicuspid で作られています");
        }
        Ok(snapshot)
    }

    /// The command that applies exactly what was reviewed.
    fn command(&self) -> Result<String, &'static str> {
        if !self.is_fresh {
            return Err(SAVED);
        }
        let place = &self.place;
        let (chart, values, set) = match &self.change {
            Change::Upgrade { chart, values, set } => (chart, values, set),
            Change::Terraform { .. } if self.plan_has_more => {
                return Err(
                    "この plan はリリースのほかも変えます。適用のコマンドは「Terraform（インフラ全体）」の確認で出します",
                );
            }
            Change::Terraform { settings, plan } => return settings.apply_command(plan),
        };
        if set
            .iter()
            .any(|assignment| assignment.contains(HIDDEN_VALUE))
        {
            return Err("--set の秘密は残していないため、この確認からは適用できません");
        }
        let installed = self
            .live
            .known()
            .is_none_or(|live| live.release.revision > 0);
        let verb = if installed { "upgrade" } else { "install" };
        let mut words: Vec<String> = ["helm", verb, &place.release].map(quote).into();
        words.push(quote(&chart.to_string_lossy()));
        for (flag, value) in [
            ("--kube-context", &place.context),
            // The kubeconfig of the terminal may be another one.
            ("--kube-apiserver", &place.server),
            ("--namespace", &place.namespace),
        ] {
            words.extend([flag.to_owned(), quote(value)]);
        }
        if installed {
            // Values of earlier revisions were not part of the review.
            words.push("--reset-values".to_owned());
        }
        for file in values {
            words.extend(["--values".to_owned(), quote(&file.to_string_lossy())]);
        }
        for assignment in set {
            words.extend(["--set".to_owned(), quote(assignment)]);
        }
        Ok(words.join(" "))
    }

    /// Why the review no longer describes what would be applied.
    pub fn outdated(&self, now: &LiveState) -> Option<String> {
        let then = self.live.known()?.release.revision;
        (then != now.release.revision).then(|| {
            format!(
                "確認した後に revision が {then} から {} に進みました",
                now.release.revision
            )
        })
    }

    pub fn review(&self) -> Review {
        let assessment = self.assess();
        let place = &self.place;
        let revision = self.live.known().map_or_else(
            || "不明".to_owned(),
            |live| match live.release.revision {
                0 => "未インストール".to_owned(),
                revision => format!("{revision}（{}）", live.release.status),
            },
        );
        Review {
            tool: Tool::Helm,
            title: format!("{} の変更確認", place.title),
            environment: place.environment.clone(),
            production: place.production,
            taken_at: self.taken_at,
            verdict: assessment.verdict,
            facts: vec![
                ("環境", place.marked_title()),
                ("クラスタ", format!("{}（{}）", place.context, place.server)),
                (
                    "リリース",
                    format!("{} / namespace {}", place.release, place.namespace),
                ),
                (
                    "変更の方法",
                    match &self.change {
                        Change::Upgrade { .. } => "helm upgrade".to_owned(),
                        Change::Terraform { plan, .. } => {
                            format!("terraform apply（{}）", plan.display())
                        }
                    },
                ),
                (
                    "読んだファイル",
                    self.digests
                        .iter()
                        .map(|digest| digest.path.display().to_string())
                        .collect::<Vec<_>>()
                        .join("、"),
                ),
                ("現在の revision", revision),
                ("確認した時刻", review::time(self.taken_at)),
            ],
            headline: assessment.phase.title(),
            summary: assessment.phase.summary().to_owned(),
            next: review::next_step(assessment.verdict, assessment.phase.next_step()),
            way_back: assessment.phase.way_back(),
            findings: assessment.findings,
            passed: assessment.passed,
            pods: assessment.pods,
            changes: assessment.changes.into_iter().map(Row::from).collect(),
            inputs: self.digests.clone(),
            command: self.command(),
        }
    }
}

impl Place {
    pub(crate) fn marked_title(&self) -> String {
        format!(
            "{}{}",
            self.title,
            if self.production { "（本番）" } else { "" }
        )
    }
}

impl InputDigest {
    pub fn of(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            sha256: digest(path)?,
        })
    }

    fn is_current(&self) -> bool {
        digest(&self.path).is_ok_and(|now| now == self.sha256)
    }
}

/// Single quotes keep `$(POD_INDEX)` and spaces as they are.
pub(crate) fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+%".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// A file, or a folder with everything in it, in the order and the spelling of
/// `find -L … ! -name .DS_Store | LC_ALL=C sort`.
fn tree(path: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![path.to_owned()];
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?.path();
            // Finder writes it whenever somebody looks into a folder.
            if entry.file_name() != Some(".DS_Store".as_ref()) {
                found.extend(tree(&entry)?);
            }
        }
    }
    found.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    Ok(found)
}

/// The digest of a file, or of every file below a directory with its path.
fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    let mut add = |file: &Path| -> Result<()> {
        let content = std::fs::read(file)?;
        let name = file.strip_prefix(path).unwrap_or(file).to_string_lossy();
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update((content.len() as u64).to_be_bytes());
        hash.update(content);
        Ok(())
    };
    tree(path)
        .and_then(|found| {
            let mut files = found.iter().filter(|path| !path.is_dir());
            files.try_for_each(|file| add(file))
        })
        .with_context(|| format!("{} を読めません", path.display()))?;
    Ok(hex(&hash.finalize()))
}

/// Which of the inputs is no longer what was reviewed.
pub fn changed_input(inputs: &[InputDigest]) -> Option<String> {
    let changed = inputs.iter().find(|input| !input.is_current())?;
    Some(format!(
        "確認した後に {} が変わりました",
        changed.path.display()
    ))
}

/// The folders among the inputs, without a slash at the end.
fn folders(inputs: &[InputDigest]) -> impl Iterator<Item = PathBuf> {
    let folders = inputs.iter().filter(|input| input.path.is_dir());
    folders.map(|input| input.path.components().collect())
}

/// Every file of the inputs as `shasum -c` wants it, so that the command itself
/// refuses to apply what nobody reviewed. The line of `-` is about the names in
/// the folders, which `guarded` hands in.
pub fn checksums(inputs: &[InputDigest]) -> Result<String> {
    let mut text = String::new();
    let mut add = |path: &str, content: &[u8]| {
        text.push_str(&format!("{}  {path}\n", hex(&Sha256::digest(content))));
    };
    let name = |path: &Path| {
        path.to_str()
            .filter(|path| !path.contains(['\n', '\\']))
            .map(str::to_owned)
            .context("ファイル名に使えない文字があります")
    };
    for input in inputs.iter().filter(|input| !input.path.is_dir()) {
        let content = std::fs::read(&input.path)
            .with_context(|| format!("{} を読めません", input.path.display()))?;
        add(&name(&input.path)?, &content);
    }
    let mut names = Vec::new();
    for folder in folders(inputs) {
        let found = tree(&folder).with_context(|| format!("{} を読めません", folder.display()))?;
        for path in found {
            let name = name(&path)?;
            if !path.is_dir() {
                add(&name, &std::fs::read(&path)?);
            }
            names.push(name + "\n");
        }
    }
    if !names.is_empty() {
        names.sort();
        add("-", names.concat().as_bytes());
    }
    Ok(text)
}

/// `command`, behind a check of the inputs against `sums`.
pub fn guarded(command: &str, sums: &Path, inputs: &[InputDigest]) -> String {
    let check = if cfg!(target_os = "macos") {
        "shasum -a 256"
    } else {
        "sha256sum"
    };
    let folders: Vec<_> = folders(inputs)
        .map(|folder| quote(&folder.to_string_lossy()))
        .collect();
    let names = if folders.is_empty() {
        String::new()
    } else {
        format!(
            "find -L {} ! -name .DS_Store | LC_ALL=C sort | ",
            folders.join(" ")
        )
    };
    format!(
        "{names}{check} --quiet -c {} && {command}",
        quote(&sums.to_string_lossy())
    )
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub struct Reader<'a> {
    pub tools: &'a Tools,
    pub environment: &'a Environment,
}

impl Reader<'_> {
    fn ask(&self, query: &Query) -> Result<String> {
        self.tools.run(
            Target {
                context: &self.environment.context,
                namespace: &self.environment.namespace,
                release: &self.environment.release,
            },
            query,
        )
    }

    /// The API server behind the context, refused when it is not the one the
    /// configuration pins.
    pub fn server(&self) -> Result<String> {
        let server = self.ask(&Query::Server).with_context(|| {
            format!(
                "kubeconfig に context {} がありません",
                self.environment.context
            )
        })?;
        let server = server.trim().to_owned();
        if let Some(expected) = &self.environment.server
            && expected.trim_end_matches('/') != server.trim_end_matches('/')
        {
            bail!(
                "接続先が設定と違います。設定は {expected}、kubeconfig の {} は {server} です",
                self.environment.context
            );
        }
        Ok(server)
    }

    pub fn live(&self) -> Result<LiveState> {
        self.server()?;
        self.read_cluster()
    }

    fn read_cluster(&self) -> Result<LiveState> {
        let taken_at = Timestamp::now();
        let (release, objects, pods, nodes) = std::thread::scope(|scope| {
            let release = scope.spawn(|| self.release());
            let objects = scope.spawn(|| ManifestSet::parse_kubectl(&self.ask(&Query::Workloads)?));
            let nodes = scope.spawn(|| Node::parse_list(&self.ask(&Query::Nodes)?));
            let pods = self
                .ask(&Query::Pods)
                .and_then(|text| ManifestSet::parse_kubectl(&text));
            (join(release), join(objects), pods, join(nodes))
        });
        let pods = pods?;
        let objects = objects?.of_release(&self.environment.release);
        Ok(LiveState {
            taken_at,
            release: release?,
            pods: Pod::of(&objects, &pods),
            objects,
            nodes: Fetched::from_result(nodes),
            load: self.environment.load.as_ref().map(|source| Load {
                name: source.name().to_owned(),
                is_rate: source.is_rate(),
                counts: Fetched::from_result(self.counts(source, &pods)),
            }),
        })
    }

    fn release(&self) -> Result<Release> {
        match self.ask(&Query::HelmStatus) {
            Ok(text) => Release::parse_status(&text),
            Err(error) if format!("{error:#}").contains("release: not found") => {
                Ok(Release::not_installed())
            }
            Err(error) => Err(error),
        }
    }

    fn counts(&self, source: &LoadSource, pods: &ManifestSet) -> Result<BTreeMap<String, Count>> {
        match source {
            LoadSource::Prometheus { service, query, .. } => {
                parse_prometheus(&self.ask(&Query::Prometheus { service, query })?)
            }
            LoadSource::MoqWasm => {
                let redis = pods.of_kind("Pod").find(|(name, pod)| {
                    pod["metadata"]["labels"]["app.kubernetes.io/name"] == "redis"
                        && Pod::parse(name, pod).serves()
                });
                let Some((pod, _)) = redis else {
                    bail!("Redis の Pod が動いていません（リレー 1 台の構成では使われません）");
                };
                parse_registry(&self.ask(&Query::RelayRegistry { pod })?)
            }
        }
    }

    /// The digests are taken first, so that an edit in between shows.
    fn rendering(&self, change: &Change) -> Result<Rendering> {
        match change {
            // The chart's defaults alone are never what a team runs.
            Change::Upgrade { values, set, .. } if values.is_empty() && set.is_empty() => {
                bail!("values がありません。設定に書くか -f で指定してください")
            }
            Change::Upgrade { chart, values, set } => Ok(Rendering {
                inputs: std::iter::once(chart)
                    .chain(values)
                    .map(|path| InputDigest::of(path))
                    .collect::<Result<_>>()?,
                chart: chart.clone(),
                values: values.clone(),
                set: set
                    .iter()
                    .map(|assignment| ("--set", assignment.clone()))
                    .collect(),
                plan_has_more: false,
                plan_is_latest: None,
                _files: None,
            }),
            Change::Terraform { settings, plan } => {
                let digest = InputDigest::of(plan)?;
                let text = settings.read_plan(self.tools, plan)?;
                let release = release::inputs(
                    &text,
                    &settings.dir,
                    &self.environment.release,
                    &self.environment.namespace,
                )?;
                Ok(Rendering {
                    inputs: vec![digest, InputDigest::of(&release.chart)?],
                    chart: release.chart.clone(),
                    values: release.values.clone(),
                    set: release.set.clone(),
                    plan_has_more: release.plan_has_more,
                    plan_is_latest: Some(settings.is_latest(self.tools, plan)),
                    _files: Some(release),
                })
            }
        }
    }

    pub fn review(&self, change: &Change) -> Result<Snapshot> {
        let server = self.server()?;
        let rendering = self.rendering(change)?;
        let live = self.read_cluster()?;
        let (before, after) = std::thread::scope(|scope| {
            let after = scope.spawn(|| {
                let text = self
                    .ask(&Query::HelmTemplate {
                        chart: &rendering.chart,
                        values: &rendering.values,
                        set: &rendering.set,
                    })
                    .context("この values でチャートを展開できません")?;
                ManifestSet::parse_rendered(&text)
            });
            let before = if live.release.revision == 0 {
                Ok(ManifestSet::default())
            } else {
                self.ask(&Query::HelmManifest)
                    .and_then(|text| ManifestSet::parse_yaml(&text))
            };
            (before, join(after))
        });
        let (before, (after, hooks)) = (before?, after?);
        let needed = needed_secrets(&after);
        let secrets = if needed.is_empty() {
            Ok(BTreeSet::new())
        } else {
            self.ask(&Query::SecretNames).map(|names| {
                names
                    .lines()
                    .filter_map(|line| line.strip_prefix("secret/"))
                    .filter(|name| needed.contains_key(*name))
                    .map(str::to_owned)
                    .collect()
            })
        };
        let hosts = hosts_to_probe(
            &Topology::new(&before, Some(&live)),
            &Topology::new(&after, Some(&live)),
        );
        Ok(Snapshot {
            schema: SNAPSHOT_SCHEMA,
            taken_at: Timestamp::now(),
            place: Place {
                environment: self.environment.name.clone(),
                title: self.environment.title().to_owned(),
                production: self.environment.production,
                context: self.environment.context.clone(),
                server,
                namespace: self.environment.namespace.clone(),
                release: self.environment.release.clone(),
            },
            change: match change.clone() {
                Change::Upgrade { chart, values, set } => Change::Upgrade {
                    chart,
                    values,
                    // `--set` can carry a secret.
                    set: set
                        .iter()
                        .map(|assignment| hide_assignment(assignment))
                        .collect(),
                },
                terraform @ Change::Terraform { .. } => terraform,
            },
            digests: rendering.inputs,
            before,
            after,
            hooks,
            live: Fetched::Known(live),
            endpoints: probe::probe_all(hosts),
            secrets: Fetched::from_result(secrets),
            plan_has_more: rendering.plan_has_more,
            plan_is_latest: rendering.plan_is_latest,
            is_fresh: true,
        })
    }
}

const HIDDEN_VALUE: &str = "‹非表示";
pub(crate) const SAVED: &str = "保存した確認からは適用できません。環境を選んで確認し直してください";

/// `--set` takes several assignments, `a=1,b=2`, and lists, `a={1,2}`.
fn hide_assignment(assignments: &str) -> String {
    let mut parts = vec![String::new()];
    let mut escaped = false;
    for c in assignments.chars() {
        if c == ',' && !escaped {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    let mut hiding = false;
    let mut shown = Vec::new();
    for part in parts {
        let (name, value) = match part.split_once('=') {
            Some((name, value)) => {
                hiding = crate::object::hides(name);
                (format!("{name}="), value)
            }
            None if hiding => continue,
            None => (String::new(), part.as_str()),
        };
        shown.push(if hiding {
            format!("{name}{HIDDEN_VALUE}›")
        } else {
            format!("{name}{}", crate::object::hide_data(value))
        });
    }
    shown.join(",")
}

fn join<T>(thread: std::thread::ScopedJoinHandle<'_, Result<T>>) -> Result<T> {
    thread
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("読み取り中に異常終了しました")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_a_shell() {
        for word in [
            "plain-1.2/x",
            "relay-$(POD_INDEX).example.com:443",
            "it's",
            "",
            "a b;rm",
        ] {
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &format!("printf %s {}", quote(word))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(output.stdout).unwrap(), word);
        }
    }

    #[test]
    fn no_secret_of_a_set_flag_survives() {
        for (given, kept) in [
            ("a.replicas=1", "a.replicas=1"),
            ("qdrant.apiKey=hunter2", "qdrant.apiKey=‹非表示›"),
            (
                "a=1,temporaryApps.signingKey=hunter2,b=2",
                "a=1,temporaryApps.signingKey=‹非表示›,b=2",
            ),
            (
                r"env.TOKEN=hunter2\,hunter2,b=x\,y",
                r"env.TOKEN=‹非表示›,b=x\,y",
            ),
            (
                "tokens={hunter2,hunter2},b={1,2}",
                "tokens=‹非表示›,b={1,2}",
            ),
            (
                "vts.env.PARTNER_CODE=hunter2",
                "vts.env.PARTNER_CODE=‹非表示›",
            ),
        ] {
            assert_eq!(hide_assignment(given), kept);
        }
    }

    #[test]
    fn a_digest_follows_content_and_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "1").unwrap();
        let first = digest(dir.path()).unwrap();
        assert_eq!(first, digest(dir.path()).unwrap());
        std::fs::rename(dir.path().join("a"), dir.path().join("b")).unwrap();
        assert_ne!(first, digest(dir.path()).unwrap());
    }

    #[test]
    fn a_secret_given_with_set_is_hidden() {
        assert_eq!(
            hide_assignment("qdrant.apiKey=hunter2"),
            "qdrant.apiKey=‹非表示›"
        );
        assert_eq!(hide_assignment("relay.replicas=3"), "relay.replicas=3");
    }
}
