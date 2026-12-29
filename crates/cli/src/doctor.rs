use std::{io::Write, process::ExitCode};

use anyhow::Result;
use cutover_core::{
    collect::Reader,
    config::{Environment, SessionSource},
    exec::{Query, Target, Tools},
};

/// Checks one thing after another and says what to do about each failure.
pub fn run(out: &mut impl Write, tools: &Tools, environment: &Environment) -> Result<ExitCode> {
    let target = Target {
        context: &environment.context,
        namespace: &environment.namespace,
        release: &environment.release,
    };
    let mut failed = false;
    let mut report = |name: &str, result: std::result::Result<String, String>| -> Result<bool> {
        let fine = result.is_ok();
        failed |= !fine;
        let (mark, text) = match result {
            Ok(text) => ("✓", text),
            Err(text) => ("✗", text),
        };
        writeln!(out, "{mark} {name}: {text}")?;
        Ok(fine)
    };
    let first_line = |text: String| text.lines().next().unwrap_or_default().trim().to_owned();

    let kubectl = tools.run(target, &Query::KubectlVersion).map(|text| {
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| Some(value["clientVersion"]["gitVersion"].as_str()?.to_owned()))
            .unwrap_or_else(|| "動作します".to_owned())
    });
    report("kubectl", kubectl.map_err(|error| format!("{error:#}")))?;
    let helm = tools.run(target, &Query::HelmVersion).map(first_line);
    report("helm", helm.map_err(|error| format!("{error:#}")))?;
    for (name, path) in std::iter::once(("チャート", &environment.chart))
        .chain(environment.values.iter().map(|path| ("values", path)))
    {
        report(
            name,
            if path.exists() {
                Ok(path.display().to_string())
            } else {
                Err(format!("{} がありません", path.display()))
            },
        )?;
    }
    let reader = Reader { tools, environment };
    let connected = report("接続先", reader.server().map_err(|error| format!("{error:#}")))?;
    if connected {
        let mut needed = vec![
            ("リリースの読み取り（secrets）", "list", "secrets", "Helm がリリースの記録を読むのに使います"),
            ("Pod の読み取り", "list", "pods", "リレーの状態を読めません"),
            ("StatefulSet の読み取り", "list", "statefulsets.apps", "リレーの構成を読めません"),
            ("Service の読み取り", "list", "services", "共有アドレスの宛先を読めません"),
            ("ノードの読み取り", "list", "nodes", "ノードの空きは「未確認」になります"),
        ];
        if environment.sessions == SessionSource::RedisExec {
            needed.push(("セッション数の読み取り（pods/exec）", "create", "pods/exec", "セッション数は「未確認」になります"));
        }
        for (name, verb, resource, without) in needed {
            // `can-i` exits with 1 for "no", so an error is a "no" too.
            let answer = tools.run(target, &Query::CanI { verb, resource });
            report(
                name,
                match answer {
                    Ok(_) => Ok("できます".to_owned()),
                    Err(error) => Err(format!("できません。{without}（{}）", format!("{error:#}").replace('\n', " "))),
                },
            )?;
        }
        let live = reader.live().map(|live| match live.release.revision {
            0 => format!("{} はまだインストールされていません", environment.release),
            revision => format!("{} revision {revision}（{}）", environment.release, live.release.status),
        });
        report("リリース", live.map_err(|error| format!("{error:#}")))?;
    }
    if let Some(terraform) = &environment.terraform {
        let version = tools.run(target, &Query::TerraformVersion).map(|_| terraform.dir.display().to_string());
        report("terraform", version.map_err(|error| format!("{error:#}")))?;
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}
