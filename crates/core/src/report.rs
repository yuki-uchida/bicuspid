//! The same review as text, Markdown and HTML, for people without the app.

use std::fmt::Write;

use crate::{
    assess::{Fate, Level, Verdict},
    diff::{Action, Effect},
    record::Record,
    review::{Review, time},
};

impl Effect {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rejected => "失敗する",
            Self::DataDeleted => "データが消える",
            Self::Stopped => "止まる",
            Self::Restarted => "再起動",
            Self::Closed => "入口がなくなる",
            Self::Redirected => "接続先が変わる",
            Self::Filtered => "通す通信が変わる",
            Self::Scaled => "台数が変わる",
            Self::Started => "新しく動く",
            Self::Unexplained => "影響不明",
            Self::Settings => "設定のみ",
        }
    }
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Create => "作成",
            Self::Update => "変更",
            Self::Delete => "削除",
            Self::Replace => "作り直し",
        }
    }
}

impl Fate {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keeps => "そのまま",
            Self::Starts => "起動",
            Self::Stops => "停止",
            Self::Replaced => "入れ替わる",
            Self::MayStop => "どれかが止まる",
        }
    }
}

pub fn text(review: &Review) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}: {}\n", review.title, review.verdict.label());
    for (name, value) in &review.facts {
        let _ = writeln!(out, "  {name}: {value}");
    }
    let _ = writeln!(
        out,
        "\n{}\n  {}\n  次: {}",
        review.headline, review.summary, review.next
    );
    if let Some(way_back) = review.way_back {
        let _ = writeln!(out, "  戻すとき: {way_back}");
    }
    for level in Level::ALL {
        for finding in review
            .findings
            .iter()
            .filter(|finding| finding.level == level)
        {
            let _ = writeln!(out, "\n[{}] {}", level.label(), finding.title);
            let _ = writeln!(out, "  影響: {}", finding.impact);
            let _ = writeln!(out, "  対応: {}", finding.action);
            for evidence in &finding.evidence {
                let _ = writeln!(out, "  根拠: {evidence}");
            }
            if let Some(source) = finding.source {
                let _ = writeln!(out, "  出典: {source}");
            }
        }
    }
    if !review.passed.is_empty() {
        let _ = writeln!(out, "\n確認できたこと");
        for check in &review.passed {
            let _ = writeln!(out, "  ✓ {}", check.title);
        }
    }
    if !review.changes.is_empty() {
        let _ = writeln!(out, "\n変わるもの（{} 件）", review.changes.len());
        for change in &review.changes {
            let _ = writeln!(
                out,
                "  {} {} … {}",
                change.action.label(),
                change.target,
                change.effect.label()
            );
        }
    }
    out
}

/// Keeps a value from ending a table cell or starting markup.
fn cell(text: &str) -> String {
    escape(text).replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn markdown(review: &Review, record: Option<&Record>) -> String {
    let mut out = format!("## {}: {}\n\n", review.title, review.verdict.label());
    for (name, value) in &review.facts {
        let _ = writeln!(out, "- {name}: {}", cell(value));
    }
    let _ = writeln!(
        out,
        "\n### {}\n\n{}  \n次: {}",
        cell(&review.headline),
        cell(&review.summary),
        cell(&review.next)
    );
    if let Some(way_back) = review.way_back {
        let _ = writeln!(out, "\n戻すとき: {way_back}");
    }
    if !review.findings.is_empty() {
        let _ = writeln!(
            out,
            "\n### 確認すること\n\n| 重さ | 内容 | 影響 | 対応 | 根拠 |\n| --- | --- | --- | --- | --- |"
        );
        for finding in &review.findings {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                finding.level.label(),
                cell(&finding.title),
                cell(&finding.impact),
                cell(&finding.action),
                finding
                    .evidence
                    .iter()
                    .map(|text| cell(text))
                    .collect::<Vec<_>>()
                    .join("<br>")
            );
        }
    }
    if !review.changes.is_empty() {
        let _ = writeln!(
            out,
            "\n### 変わるもの\n\n| 操作 | 対象 | 影響 |\n| --- | --- | --- |"
        );
        for change in &review.changes {
            let _ = writeln!(
                out,
                "| {} | {} | {} |",
                change.action.label(),
                cell(&change.target),
                change.effect.label()
            );
        }
    }
    if let Some(record) = record {
        let _ = writeln!(
            out,
            "\n### 確認の記録\n\n- 確認した人: {}\n- 確認した日時: {}\n- Bicuspid: {VERSION}",
            cell(&record.reviewer),
            time(record.reviewed_at)
        );
        for item in &record.acknowledged {
            let _ = writeln!(out, "- [x] {}", cell(item));
        }
        let _ = writeln!(out, "\n```sh\n{}\n```", record.command);
    }
    out
}

pub fn html(review: &Review, record: Option<&Record>) -> String {
    let tone = match review.verdict {
        Verdict::Stop => "stop",
        Verdict::Review => "review",
        Verdict::Clear | Verdict::NoChange => "clear",
    };
    let mut body = String::new();
    let _ = write!(
        body,
        "<h1>{}</h1><p class=\"verdict {tone}\">{}</p><dl>",
        escape(&review.title),
        review.verdict.label()
    );
    for (name, value) in &review.facts {
        let _ = write!(body, "<dt>{name}</dt><dd>{}</dd>", escape(value));
    }
    let _ = write!(
        body,
        "</dl><h2>{}</h2><p>{}</p><p>次: {}</p>",
        escape(&review.headline),
        escape(&review.summary),
        escape(&review.next)
    );
    if let Some(way_back) = review.way_back {
        let _ = write!(body, "<p>戻すとき: {way_back}</p>");
    }
    if !review.pods.is_empty() {
        body.push_str("<table><tr><th>Pod</th><th>ワークロード</th><th>どうなるか</th></tr>");
        for pod in &review.pods {
            let _ = write!(
                body,
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escape(&pod.pod),
                escape(&pod.workload.name),
                pod.fate.label()
            );
        }
        body.push_str("</table>");
    }
    if !review.findings.is_empty() {
        body.push_str("<h2>確認すること</h2>");
    }
    for finding in &review.findings {
        let class = match finding.level {
            Level::Stop => "stop",
            Level::Unknown => "unknown",
            Level::Caution => "review",
            Level::Note => "note",
        };
        let _ = write!(
            body,
            "<section class=\"finding {class}\"><h3><span>{}</span> {}</h3><p>{}</p><p><b>対応</b> {}</p>",
            finding.level.label(),
            escape(&finding.title),
            escape(&finding.impact),
            escape(&finding.action)
        );
        if !finding.evidence.is_empty() {
            body.push_str("<ul>");
            for evidence in &finding.evidence {
                let _ = write!(body, "<li><code>{}</code></li>", escape(evidence));
            }
            body.push_str("</ul>");
        }
        if let Some(source) = finding.source {
            let _ = write!(body, "<p class=\"source\">出典: {}</p>", escape(source));
        }
        body.push_str("</section>");
    }
    if !review.passed.is_empty() {
        body.push_str("<h2>確認できたこと</h2><ul>");
        for check in &review.passed {
            let _ = write!(body, "<li>{}</li>", escape(&check.title));
        }
        body.push_str("</ul>");
    }
    if !review.changes.is_empty() {
        body.push_str("<h2>変わるもの</h2>");
        for change in &review.changes {
            let _ = write!(
                body,
                "<details><summary>{} <code>{}</code> … {}</summary><table><tr><th>項目</th><th>変更前</th><th>変更後</th></tr>",
                change.action.label(),
                escape(&change.target),
                change.effect.label()
            );
            for field in &change.fields {
                let show = |value: &Option<String>| escape(value.as_deref().unwrap_or("なし"));
                let _ = write!(
                    body,
                    "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                    escape(&field.path),
                    show(&field.before),
                    show(&field.after)
                );
            }
            body.push_str("</table></details>");
        }
    }
    if let Some(record) = record {
        let _ = write!(
            body,
            "<h2>確認の記録</h2><dl><dt>確認した人</dt><dd>{}</dd><dt>確認した日時</dt><dd>{}</dd><dt>Bicuspid</dt><dd>{VERSION}</dd></dl><ul>",
            escape(&record.reviewer),
            time(record.reviewed_at)
        );
        for item in &record.acknowledged {
            let _ = write!(body, "<li>{}</li>", escape(item));
        }
        let _ = write!(body, "</ul><pre>{}</pre>", escape(&record.command));
    }
    format!(
        "<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{}</title><style>{STYLE}</style><main>{body}</main></html>\n",
        escape(&review.title)
    )
}

const STYLE: &str = "\
:root{color-scheme:light dark;--stop:#c62828;--review:#b26a00;--unknown:#6a4fb3;--clear:#2e7d32;--note:#546e7a}\
body{font:15px/1.7 system-ui,'Hiragino Sans','Noto Sans JP',sans-serif;margin:0}main{max-width:60rem;margin:auto;padding:2rem 1.25rem}\
h1{font-size:1.4rem}h2{font-size:1.1rem;margin-top:2rem}h3{font-size:1rem;margin:0}\
.verdict{font-size:1.25rem;font-weight:700}.verdict.stop{color:var(--stop)}.verdict.review{color:var(--review)}.verdict.clear{color:var(--clear)}\
dl{display:grid;grid-template-columns:max-content 1fr;gap:.1rem 1rem}dt{opacity:.7}dd{margin:0;overflow-wrap:anywhere}\
table{border-collapse:collapse;width:100%}td,th{border-bottom:1px solid #8884;padding:.35rem .6rem;text-align:left;vertical-align:top;overflow-wrap:anywhere}\
.finding{border-left:4px solid var(--note);padding:.6rem 1rem;margin:.8rem 0;background:#8881}\
.finding.stop{border-color:var(--stop)}.finding.review{border-color:var(--review)}.finding.unknown{border-color:var(--unknown)}\
.finding p,.finding ul{margin:.3rem 0}.source{opacity:.7;font-size:.85rem}code,pre{font-family:ui-monospace,monospace;font-size:.88em}pre{white-space:pre-wrap;overflow-wrap:anywhere;padding:.8rem;background:#8882}";
