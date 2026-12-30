//! Finds out why an environment cannot be read, one step after another.

use crate::{
    collect::Reader,
    exec::{Query, Target},
    live::{Fetched, LiveState},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    /// What was found, or what is wrong and what that means.
    pub result: Result<String, String>,
}

impl Reader<'_> {
    /// Hands every check to `report` as soon as it is done.
    pub fn diagnose(&self, mut report: impl FnMut(Check)) {
        let Reader { tools, environment } = self;
        let target = Target {
            context: &environment.context,
            namespace: &environment.namespace,
            release: &environment.release,
        };
        let mut report = |name: &str, result: anyhow::Result<String>| {
            let fine = result.is_ok();
            report(Check {
                name: name.to_owned(),
                result: result.map_err(|error| format!("{error:#}")),
            });
            fine
        };
        let first_line = |text: String| text.lines().next().unwrap_or_default().trim().to_owned();

        report(
            "kubectl",
            tools.run(target, &Query::KubectlVersion).map(|text| {
                serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|value| {
                        Some(value["clientVersion"]["gitVersion"].as_str()?.to_owned())
                    })
                    .unwrap_or_else(|| "動作します".to_owned())
            }),
        );
        report(
            "helm",
            tools.run(target, &Query::HelmVersion).map(first_line),
        );
        let exists = |path: &std::path::Path| {
            if path.exists() {
                Ok(path.display().to_string())
            } else {
                Err(anyhow::anyhow!("{} がありません", path.display()))
            }
        };
        report("チャート", exists(&environment.chart));
        for path in &environment.values {
            report("values", exists(path));
        }
        if let Some(terraform) = &environment.terraform {
            report(
                "terraform",
                tools
                    .run(target, &Query::TerraformVersion)
                    .and_then(|_| exists(&terraform.dir)),
            );
        }
        if environment.production && environment.server.is_none() {
            report(
                "本番の接続先の固定",
                Err(anyhow::anyhow!(
                    "設定に server がありません。kubeconfig の {} が別のクラスタを指していても気づけません。下の「接続先」が本番なら、その URL を server に書きます",
                    environment.context
                )),
            );
        }
        if !report("接続先", self.server()) {
            return;
        }
        let needed = [
            (
                "リリースの読み取り（secrets）",
                "list",
                "secrets",
                "Helm がリリースの記録を読むのに使います",
            ),
            (
                "Pod の読み取り",
                "list",
                "pods",
                "いま動いているものを読めません",
            ),
            (
                "Deployment の読み取り",
                "list",
                "deployments.apps",
                "リリースの構成を読めません",
            ),
            (
                "StatefulSet の読み取り",
                "list",
                "statefulsets.apps",
                "リリースの構成を読めません",
            ),
            (
                "DaemonSet の読み取り",
                "list",
                "daemonsets.apps",
                "リリースの構成を読めません",
            ),
            (
                "Service の読み取り",
                "list",
                "services",
                "接続がどの Pod に届くかを読めません",
            ),
            (
                "Ingress の読み取り",
                "list",
                "ingresses.networking.k8s.io",
                "接続の入口を読めません",
            ),
            (
                "ノードの読み取り",
                "list",
                "nodes",
                "ノードの空きは「未確認」になります",
            ),
        ];
        for (name, verb, resource, without) in needed {
            // `can-i` exits with 1 for "no", so an error is a "no" too.
            let answer = tools.run(target, &Query::CanI { verb, resource });
            report(
                name,
                answer.map(|_| "できます".to_owned()).map_err(|error| {
                    anyhow::anyhow!(
                        "できません。{without}（{}）",
                        format!("{error:#}").replace('\n', " ")
                    )
                }),
            );
        }
        let live = self.live();
        // Asked for real: whether it may ask says nothing about the answer.
        if let Ok(LiveState {
            pods,
            load: Some(load),
            ..
        }) = &live
        {
            let result = match &load.counts {
                Fetched::Known(counts) => {
                    match pods
                        .iter()
                        .filter(|pod| counts.contains_key(&pod.name))
                        .count()
                    {
                        0 => Err(anyhow::anyhow!(
                            "答えは返りましたが、このリリースの Pod の数がありません。設定の query と、pod のラベルを確かめます"
                        )),
                        count => Ok(format!("{count} 台の Pod の数を読めました")),
                    }
                }
                Fetched::Unavailable(reason) => Err(anyhow::anyhow!(
                    "読めません。図では「?」になります（{reason}）"
                )),
            };
            report(&format!("Pod ごとの{}", load.name), result);
        }
        report(
            "リリース",
            live.map(|live| match live.release.revision {
                0 => format!("{} はまだインストールされていません", environment.release),
                revision => format!(
                    "{} revision {revision}（{}）",
                    environment.release, live.release.status
                ),
            }),
        );
    }
}
