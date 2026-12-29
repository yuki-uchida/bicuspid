//! The Helm release a plan changes, so that its effect on the relays is judged
//! exactly like a `helm upgrade`.

use std::{
    fs::Permissions,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

/// What `helm template` needs to render what Terraform would apply. The files
/// may hold secrets: they are only for the owner, and go with this value.
pub(crate) struct ReleaseInputs {
    pub chart: PathBuf,
    pub values: Vec<PathBuf>,
    pub set: Vec<(&'static str, String)>,
    /// The plan changes something besides this release.
    pub plan_has_more: bool,
    _files: tempfile::TempDir,
}

/// `text` is `terraform show -json` of the plan that ran in `dir`.
pub(crate) fn inputs(text: &str, dir: &Path, name: &str, namespace: &str) -> Result<ReleaseInputs> {
    let plan: Value =
        serde_json::from_str(text).context("terraform show の出力を JSON として読めません")?;
    let changing = || {
        plan["resource_changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|change| {
                let actions = &change["change"]["actions"];
                *actions != json!(["no-op"]) && *actions != json!(["read"])
            })
    };
    let change = changing()
        .find(|change| {
            let release = |side: &str| {
                let values = &change["change"][side];
                values["name"] == name
                    && values["namespace"].as_str().unwrap_or("default") == namespace
            };
            change["type"] == "helm_release" && (release("after") || release("before"))
        })
        .with_context(|| {
            format!("この plan に Helm リリース {name}（namespace {namespace}）の変更はありません")
        })?;
    let (after, unknown) = (
        &change["change"]["after"],
        &change["change"]["after_unknown"],
    );
    ensure!(
        after.is_object(),
        "この plan は Helm リリース {name} を削除します"
    );
    for field in [
        "values",
        "set",
        "set_list",
        "set_sensitive",
        "chart",
        "version",
    ] {
        ensure!(
            !has_true(&unknown[field]),
            "{field} が適用後に決まるため、チャートを展開できません"
        );
    }
    for (field, why) in [
        ("reuse_values", "前の revision の values に重ねる設定"),
        ("postrender", "チャートの出力を書き換える設定"),
        ("set_wo", "plan に値が残らない設定"),
    ] {
        let value = &after[field];
        let used = value == true
            || value.as_object().is_some_and(|map| !map.is_empty())
            || value.as_array().is_some_and(|list| !list.is_empty());
        ensure!(
            !used,
            "helm_release の {field}（{why}）には対応していません"
        );
    }
    let chart = after["chart"]
        .as_str()
        .context("helm_release に chart がありません")?;
    if after["repository"]
        .as_str()
        .is_some_and(|text| !text.is_empty())
        || chart.contains("://")
    {
        bail!(
            "リポジトリにあるチャート {chart} には対応していません。同じ版を手元に取得し、設定の chart と values で cutover check を実行してください"
        );
    }

    let files = tempfile::Builder::new()
        .prefix("cutover-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .context("一時フォルダを作れません")?;
    let write = |name: String, text: &str| -> Result<PathBuf> {
        let path = files.path().join(name);
        std::fs::write(&path, text)?;
        Ok(path)
    };
    let list = |field: &str| after[field].as_array().cloned().unwrap_or_default();
    let mut values = Vec::new();
    for (index, text) in list("values").iter().enumerate() {
        values.push(write(
            format!("values-{index}.yaml"),
            text.as_str().context("values が文字列ではありません")?,
        )?);
    }
    let mut set = Vec::new();
    // `set_list` before `set`, the order the provider applies them in.
    for entry in list("set_list") {
        let items: Vec<&str> = entry["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        set.push((
            "--set",
            format!("{}={{{}}}", text_of(&entry, "name")?, items.join(",")),
        ));
    }
    for entry in list("set") {
        let flag = match entry["type"].as_str() {
            Some("string") => "--set-string",
            Some("literal") => "--set-literal",
            _ => "--set",
        };
        set.push((
            flag,
            format!("{}={}", text_of(&entry, "name")?, text_of(&entry, "value")?),
        ));
    }
    for (index, entry) in list("set_sensitive").iter().enumerate() {
        // Through a file, because everyone on the machine can list arguments.
        let path = write(format!("secret-{index}"), text_of(entry, "value")?)?;
        set.push((
            "--set-file",
            format!("{}={}", text_of(entry, "name")?, path.display()),
        ));
    }
    Ok(ReleaseInputs {
        chart: dir.join(chart),
        values,
        set,
        plan_has_more: changing().count() > 1,
        _files: files,
    })
}

fn text_of<'a>(entry: &'a Value, field: &str) -> Result<&'a str> {
    entry[field]
        .as_str()
        .with_context(|| format!("helm_release の set に {field} がありません"))
}

fn has_true(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Array(items) => items.iter().any(has_true),
        Value::Object(map) => map.values().any(has_true),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(after: Value, unknown: Value) -> String {
        json!({"resource_changes": [
            {"type": "helm_release", "change": {"after": {"name": "other", "namespace": "moqt"}, "after_unknown": {}}},
            {"type": "helm_release", "change": {"after": after, "after_unknown": unknown}}
        ]})
        .to_string()
    }

    #[test]
    fn everything_terraform_passes_to_helm_is_passed_on() {
        let after = json!({"name": "moqt", "namespace": "moqt", "chart": "../chart", "values": ["a: 1", "a: 2"],
            "set": [{"name": "x", "value": "1", "type": "string"}], "set_sensitive": [{"name": "auth.token", "value": "hunter2"}],
            "set_list": [{"name": "l", "value": ["p", "q"]}], "reuse_values": false, "postrender": null});
        let inputs = inputs(&plan(after, json!({})), Path::new("/infra"), "moqt", "moqt").unwrap();
        assert_eq!(inputs.chart, Path::new("/infra/../chart"));
        assert_eq!(std::fs::read_to_string(&inputs.values[1]).unwrap(), "a: 2");
        assert_eq!(inputs.set[0], ("--set", "l={p,q}".into()));
        assert_eq!(inputs.set[1], ("--set-string", "x=1".into()));
        assert_eq!(inputs.set[2].0, "--set-file");
        assert!(!inputs.set[2].1.contains("hunter2"));
        let folder = inputs.values[0].parent().unwrap().to_owned();
        assert_eq!(
            std::fs::metadata(&folder).unwrap().permissions().mode() & 0o077,
            0
        );
        drop(inputs);
        assert!(!folder.exists());
    }

    #[test]
    fn what_cannot_be_rendered_faithfully_is_refused() {
        let base = || json!({"name": "moqt", "namespace": "moqt", "chart": "../chart", "values": ["a: 1"]});
        let refuse = |edit: fn(&mut Value), unknown: Value, reason: &str| {
            let mut after = base();
            edit(&mut after);
            let error = inputs(&plan(after, unknown), Path::new("/infra"), "moqt", "moqt")
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(reason), "{error}");
        };
        refuse(|_| {}, json!({"values": [true]}), "適用後に決まる");
        refuse(
            |after| after["reuse_values"] = true.into(),
            json!({}),
            "reuse_values",
        );
        refuse(
            |after| after["repository"] = "https://example.com".into(),
            json!({}),
            "リポジトリにあるチャート",
        );
        refuse(|after| *after = Value::Null, json!({}), "変更はありません");
        refuse(
            |after| after["namespace"] = "elsewhere".into(),
            json!({}),
            "変更はありません",
        );
    }
}
