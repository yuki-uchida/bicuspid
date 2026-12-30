//! Runs kubectl, helm and terraform. `Query` lists every command Bicuspid can
//! run, and none of them changes a cluster: there is no way to spell one that does.

use std::{
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::config::service_parts;

const TIMEOUT: Duration = Duration::from_secs(45);
const API_TIMEOUT: &str = "--request-timeout=20s";

/// One release in one cluster. The context is always spelled out, so the
/// current context of the kubeconfig never decides anything.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub context: &'a str,
    pub namespace: &'a str,
    pub release: &'a str,
}

#[derive(Debug, Clone)]
pub enum Query<'a> {
    KubectlVersion,
    /// The API server the context points at.
    Server,
    Workloads,
    Pods,
    /// Only the names: `kubectl -o name` keeps the content to itself.
    SecretNames,
    Nodes,
    /// Whether the operator may do something, for `doctor`.
    CanI {
        verb: &'a str,
        resource: &'a str,
    },
    /// A GET that the API server passes on to Prometheus.
    Prometheus {
        /// `NAMESPACE/NAME:PORT`.
        service: &'a str,
        query: &'a str,
    },
    /// The sessions of the relays of moq-wasm.
    RelayRegistry {
        pod: &'a str,
    },
    HelmVersion,
    HelmStatus,
    HelmManifest,
    /// Renders the chart. `--dry-run=server` lets the chart's `lookup` read
    /// Secrets it generated earlier; nothing is sent to be applied.
    HelmTemplate {
        chart: &'a Path,
        values: &'a [PathBuf],
        set: &'a [(&'static str, String)],
    },
    TerraformVersion,
    /// `plan` is `None` for the state.
    TerraformShow {
        dir: &'a Path,
        plan: Option<&'a Path>,
    },
    /// The whole state, secrets included. `tf` keeps only its version.
    TerraformState {
        dir: &'a Path,
    },
}

/// Reads the relays' own registrations. `EVAL_RO` makes Redis refuse any write,
/// and SCAN does not block it the way KEYS would.
const REGISTRY_SCRIPT: &str = "local out, cursor = {}, '0' \
repeat \
local page = redis.call('SCAN', cursor, 'MATCH', 'relay:*', 'COUNT', 1000) \
cursor = page[1] \
for _, key in ipairs(page[2]) do \
local flat, relay = redis.call('HGETALL', key), {} \
for i = 1, #flat, 2 do relay[flat[i]] = flat[i + 1] end \
if relay.relay_id then out[#out + 1] = relay end \
end \
until cursor == '0' \
return cjson.encode(out)";

impl Query<'_> {
    fn program(&self) -> &'static str {
        match self {
            Self::KubectlVersion
            | Self::Server
            | Self::Workloads
            | Self::Pods
            | Self::SecretNames
            | Self::Nodes
            | Self::CanI { .. }
            | Self::Prometheus { .. }
            | Self::RelayRegistry { .. } => "kubectl",
            Self::HelmVersion
            | Self::HelmStatus
            | Self::HelmManifest
            | Self::HelmTemplate { .. } => "helm",
            Self::TerraformVersion | Self::TerraformShow { .. } | Self::TerraformState { .. } => {
                "terraform"
            }
        }
    }

    fn arguments(&self, target: Target) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = Vec::new();
        let mut add = |items: &[&dyn AsRef<OsStr>]| {
            arguments.extend(items.iter().map(|item| item.as_ref().to_owned()));
        };
        match self {
            Self::KubectlVersion => add(&[&"version", &"--client", &"-o", &"json"]),
            Self::Server => add(&[
                &"config",
                &"view",
                &"--minify",
                &"--context",
                &target.context,
                &"-o",
                &"jsonpath={.clusters[0].cluster.server}",
            ]),
            // Everything in the namespace: no label is sure to be on it all.
            Self::Workloads => add(&[
                &"get",
                &"deployments.apps,statefulsets.apps,daemonsets.apps,services,ingresses.networking.k8s.io",
                &"--context",
                &target.context,
                &"--namespace",
                &target.namespace,
                &"-o",
                &"json",
                &API_TIMEOUT,
            ]),
            Self::Pods => add(&[
                &"get",
                &"pods",
                &"--context",
                &target.context,
                &"--namespace",
                &target.namespace,
                &"-o",
                &"json",
                &API_TIMEOUT,
            ]),
            Self::SecretNames => add(&[
                &"get",
                &"secrets",
                &"--context",
                &target.context,
                &"--namespace",
                &target.namespace,
                &"-o",
                &"name",
                &API_TIMEOUT,
            ]),
            Self::Nodes => add(&[
                &"get",
                &"nodes",
                &"--context",
                &target.context,
                &"-o",
                &"json",
                &API_TIMEOUT,
            ]),
            Self::CanI { verb, resource } => {
                // `pods/exec` alone would mean a Pod with the name exec.
                let (resource, subresource) = resource.split_once('/').unwrap_or((resource, ""));
                add(&[
                    &"auth",
                    &"can-i",
                    verb,
                    &resource,
                    &format!("--subresource={subresource}"),
                    &"--context",
                    &target.context,
                    &"--namespace",
                    &target.namespace,
                    &API_TIMEOUT,
                ]);
            }
            Self::Prometheus { service, query } => {
                let (namespace, name, port) = service_parts(service).unwrap_or_default();
                add(&[
                    &"get",
                    &"--raw",
                    &format!(
                        "/api/v1/namespaces/{namespace}/services/{name}:{port}/proxy/api/v1/query?query={}",
                        percent_encode(query)
                    ),
                    &"--context",
                    &target.context,
                    &API_TIMEOUT,
                ]);
            }
            Self::RelayRegistry { pod } => add(&[
                &"exec",
                pod,
                &"--context",
                &target.context,
                &"--namespace",
                &target.namespace,
                &API_TIMEOUT,
                &"--",
                &"redis-cli",
                &"EVAL_RO",
                &REGISTRY_SCRIPT,
                &"0",
            ]),
            Self::HelmVersion => add(&[&"version", &"--short"]),
            Self::HelmStatus => add(&[
                &"status",
                &target.release,
                &"--kube-context",
                &target.context,
                &"--namespace",
                &target.namespace,
                &"-o",
                &"json",
            ]),
            Self::HelmManifest => add(&[
                &"get",
                &"manifest",
                &target.release,
                &"--kube-context",
                &target.context,
                &"--namespace",
                &target.namespace,
            ]),
            Self::HelmTemplate { chart, values, set } => {
                add(&[
                    &"template",
                    &target.release,
                    chart,
                    &"--kube-context",
                    &target.context,
                    &"--namespace",
                    &target.namespace,
                    &"--is-upgrade",
                    &"--dry-run=server",
                ]);
                for file in *values {
                    add(&[&"--values", file]);
                }
                for (flag, assignment) in *set {
                    add(&[flag, assignment]);
                }
            }
            Self::TerraformVersion => add(&[&"version", &"-json"]),
            Self::TerraformShow { dir, plan } => {
                let mut chdir = OsString::from("-chdir=");
                chdir.push(dir);
                add(&[&chdir, &"show", &"-json", &"-no-color"]);
                if let Some(plan) = plan {
                    add(&[plan]);
                }
            }
            Self::TerraformState { dir } => {
                let mut chdir = OsString::from("-chdir=");
                chdir.push(dir);
                add(&[&chdir, &"state", &"pull"]);
            }
        }
        arguments
    }
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Where the programs are. An app started from the Dock gets a bare PATH, so
/// this asks the login shell, where kubectl's auth plugins are set up too.
#[derive(Debug, Clone)]
pub struct Tools {
    path: OsString,
}

impl Tools {
    pub fn from_path(path: impl Into<OsString>) -> Self {
        Self { path: path.into() }
    }

    pub fn discover() -> Self {
        let current = std::env::var_os("PATH").unwrap_or_default();
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
        // A marker, because a login shell may print a greeting first.
        let login = run(
            Command::new(shell).args(["-lc", "printf '\\n__PATH__%s' \"$PATH\""]),
            Duration::from_secs(5),
        )
        .ok()
        .and_then(|output| Some(output.rsplit_once("__PATH__")?.1.trim().to_owned()))
        .unwrap_or_default();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let usual = [
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            home.join("google-cloud-sdk/bin"),
        ];
        let mut directories: Vec<PathBuf> = Vec::new();
        for directory in std::env::split_paths(&current)
            .chain(std::env::split_paths(&login))
            .chain(usual)
        {
            if directory.is_absolute() && !directories.contains(&directory) {
                directories.push(directory);
            }
        }
        Self {
            path: std::env::join_paths(directories).unwrap_or(current),
        }
    }

    pub fn find(&self, program: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.path)
            .map(|directory| directory.join(program))
            .find(|path| path.is_file())
    }

    /// Terraform reads its own directory, not a release in a cluster.
    pub fn terraform(&self, query: &Query) -> Result<String> {
        self.run(
            Target {
                context: "",
                namespace: "",
                release: "",
            },
            query,
        )
    }

    pub fn run(&self, target: Target, query: &Query) -> Result<String> {
        let name = query.program();
        let program = self.find(name).with_context(|| {
            format!("{name} が見つかりません。インストールして PATH に入れてください")
        })?;
        let mut command = Command::new(program);
        command
            .args(query.arguments(target))
            .env("PATH", &self.path);
        run(&mut command, TIMEOUT).with_context(|| format!("{name} が失敗しました"))
    }
}

/// Runs a program to its end, or stops it and its children at the deadline.
fn run(command: &mut Command, timeout: Duration) -> Result<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Of its own, so that a hanging auth plugin is stopped with it.
        .process_group(0)
        .spawn()
        .context("起動できません")?;
    let deadline = Instant::now() + timeout;
    let stdout = child.stdout.take().map(drain).context("stdout")?;
    let stderr = child.stderr.take().map(drain).context("stderr")?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            if let Some(group) = i32::try_from(child.id())
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
            let _ = child.wait();
            bail!("{} 秒待っても応答がありません", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    // The program has ended; a child of it that keeps the pipe open is not worth waiting for.
    let rest = Duration::from_secs(5);
    let stdout = stdout.recv_timeout(rest).unwrap_or_default();
    let stderr = stderr.recv_timeout(rest).unwrap_or_default();
    if !status.success() {
        let message = String::from_utf8_lossy(&stderr);
        let message = if message.trim().is_empty() {
            String::from_utf8_lossy(&stdout)
        } else {
            message
        };
        // An error can quote a rendered manifest.
        bail!(
            "{}",
            crate::object::hide_text(last_lines(&without_log(&message), 6))
        );
    }
    String::from_utf8(stdout).context("出力が UTF-8 ではありません")
}

fn drain(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    receiver
}

/// kubectl logs every attempt in the format of klog, such as
/// `E1230 09:00:00.000000    1234 memcache.go:265] ...`, before it says in one
/// line what is wrong.
fn without_log(message: &str) -> String {
    let is_log = |line: &str| {
        let mut letters = line.chars();
        letters.next().is_some_and(|c| "IWEF".contains(c))
            && letters.by_ref().take(4).all(|c| c.is_ascii_digit())
            && line.contains(".go:")
    };
    let said: Vec<&str> = message
        .trim()
        .lines()
        .filter(|line| !is_log(line))
        .collect();
    if said.is_empty() {
        message.trim().to_owned()
    } else {
        said.join("\n")
    }
}

fn last_lines(text: &str, count: usize) -> &str {
    text.rmatch_indices('\n')
        .nth(count - 1)
        .map_or(text, |(index, _)| &text[index + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: Target = Target {
        context: "ctx",
        namespace: "ns",
        release: "rel",
    };

    fn every_query() -> Vec<Query<'static>> {
        vec![
            Query::KubectlVersion,
            Query::Server,
            Query::Workloads,
            Query::Pods,
            Query::Nodes,
            Query::CanI {
                verb: "get",
                resource: "pods",
            },
            Query::Prometheus {
                service: "monitoring/prometheus:80",
                query: "sum by (pod) (x{a=\"b\"})",
            },
            Query::RelayRegistry { pod: "redis-0" },
            Query::HelmVersion,
            Query::HelmStatus,
            Query::HelmManifest,
            Query::HelmTemplate {
                chart: Path::new("/c"),
                values: &[],
                set: &[],
            },
            Query::TerraformVersion,
            Query::TerraformShow {
                dir: Path::new("/t"),
                plan: None,
            },
            Query::TerraformState {
                dir: Path::new("/t"),
            },
        ]
    }

    #[test]
    fn every_command_only_reads() {
        for query in every_query() {
            let arguments: Vec<String> = query
                .arguments(TARGET)
                .into_iter()
                .map(|argument| argument.into_string().unwrap())
                .collect();
            let command = arguments.join(" ");
            let verb = arguments
                .iter()
                .find(|argument| !argument.starts_with('-'))
                .unwrap()
                .as_str();
            let reads = match query.program() {
                "kubectl" => match verb {
                    "get" | "version" => true,
                    "config" => arguments[1] == "view",
                    "auth" => arguments[1] == "can-i",
                    "exec" => command.contains("-- redis-cli EVAL_RO "),
                    _ => false,
                },
                "helm" => matches!(verb, "version" | "status" | "get" | "template"),
                "terraform" => {
                    matches!(verb, "version" | "show") || command.ends_with(" state pull")
                }
                other => panic!("{other}"),
            };
            assert!(reads, "{command}");
            // Whatever talks to a cluster names it.
            if query.program() != "terraform" && verb != "version" {
                assert!(
                    arguments.iter().any(|argument| argument == "ctx"),
                    "{command}"
                );
            }
        }
    }

    #[test]
    fn a_query_cannot_leave_its_place_in_the_url() {
        let query = Query::Prometheus {
            service: "mon/prom:80",
            query: "a{b=\"c\"} + d&e=/../f",
        };
        assert_eq!(
            query.arguments(TARGET)[2],
            "/api/v1/namespaces/mon/services/prom:80/proxy/api/v1/query?query=a%7Bb%3D%22c%22%7D%20%2B%20d%26e%3D%2F..%2Ff"
        );
    }

    #[test]
    fn a_hanging_program_is_stopped_with_its_children() {
        let started = Instant::now();
        let error = run(
            Command::new("/bin/sh").args(["-c", "sleep 30 & sleep 30"]),
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(error.to_string().contains("応答がありません"));
    }

    #[test]
    fn an_error_shows_the_reason_without_secrets() {
        let error = run(
            Command::new("/bin/sh").args([
                "-c",
                "echo 'cannot reach redis://user:hunter2@host' >&2; exit 1",
            ]),
            TIMEOUT,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("cannot reach") && !error.contains("hunter2"),
            "{error}"
        );
    }

    #[test]
    fn an_error_is_not_buried_under_what_kubectl_logs() {
        let attempt = r#"E1230 09:12:33.104214   81236 memcache.go:265] "Unhandled Error" err="couldn't get current server API group list""#;
        let refused = "The connection to the server 127.0.0.1:6443 was refused";
        assert_eq!(
            without_log(&format!("{attempt}\n{attempt}\n{refused}\n")),
            refused
        );
        assert_eq!(without_log(&format!("{attempt}\n")), attempt);
        assert_eq!(
            without_log("Error: no\nEvery line stays"),
            "Error: no\nEvery line stays"
        );
    }

    #[test]
    fn a_missing_program_says_so() {
        let error = Tools::from_path("/nonexistent")
            .run(TARGET, &Query::HelmVersion)
            .unwrap_err();
        assert!(error.to_string().contains("helm が見つかりません"));
    }
}
