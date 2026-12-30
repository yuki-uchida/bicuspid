use std::{
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use bicuspid_core::{
    collect::Reader,
    config::Config,
    exec::Tools,
    tf::{
        self, Area, Resource,
        progress::{Outcome, Progress},
    },
};
use clap::Subcommand;
use jiff::Timestamp;

use crate::{Format, Place, save, show, status};

#[derive(Subcommand)]
pub enum Command {
    /// Terraform が最後に確認したインフラを表示する
    Status(Place),
    /// plan で何が起きるかを確かめる（終了コードは bicuspid check と同じ）
    Check {
        #[command(flatten)]
        place: Place,
        /// 設定の plan の代わりに使うファイル（terraform plan -out のもの、または show -json の .json）
        #[arg(long)]
        plan: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t)]
        format: Format,
        /// 確認の元になった情報を保存する
        #[arg(long)]
        save: Option<PathBuf>,
    },
    /// 適用中の動きを、terraform apply -json のログから追う
    Watch {
        #[command(flatten)]
        place: Place,
        /// 設定の log の代わりに使うファイル
        #[arg(long)]
        log: Option<PathBuf>,
        /// この秒数が過ぎたら終わる
        #[arg(long)]
        timeout: Option<u64>,
    },
}

pub fn run(
    out: &mut impl Write,
    tools: &Tools,
    config: &Config,
    command: Command,
) -> Result<ExitCode> {
    match command {
        Command::Status(place) => {
            let environment = config.environment(place.env.as_deref())?;
            let resources = environment.terraform()?.state(tools)?;
            writeln!(
                out,
                "{} のインフラ（Terraform が最後に確認したもの）",
                environment.title()
            )?;
            print(out, &resources)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Check {
            place,
            plan,
            format,
            save: to,
        } => {
            let environment = config.environment(place.env.as_deref())?;
            let plan = plan.map(std::path::absolute).transpose()?;
            let snapshot = Reader { tools, environment }.review_plan(plan.as_deref())?;
            if let Some(path) = to {
                save(&path, &serde_json::to_string(&snapshot)?)?;
            }
            show(out, &snapshot.review(), format)
        }
        Command::Watch {
            place,
            log,
            timeout,
        } => {
            let environment = config.environment(place.env.as_deref())?;
            let log = match log {
                Some(log) => log,
                None => environment
                    .terraform()?
                    .log
                    .clone()
                    .context("ログの場所がありません。設定の terraform.log に書くか、--log で指定してください")?,
            };
            follow(out, &log, timeout)
        }
    }
}

fn print(out: &mut impl Write, resources: &[Resource]) -> Result<()> {
    if resources.is_empty() {
        writeln!(out, "\n  リソースはありません")?;
    }
    for area in Area::ALL {
        let mut here: Vec<&Resource> = resources
            .iter()
            .filter(|resource| Area::of(&resource.kind) == area)
            .collect();
        if here.is_empty() {
            continue;
        }
        here.sort_by_key(|resource| &resource.address);
        writeln!(out, "\n  {}", area.label())?;
        for resource in here {
            let inside = tf::parent(resource, resources).map_or_else(String::new, |parent| {
                format!("  （{} の中）", parent.address)
            });
            let facts = resource.facts();
            let facts = if facts.is_empty() {
                String::new()
            } else {
                format!("  {}", facts.join("・"))
            };
            writeln!(
                out,
                "    {}  {}{facts}{inside}",
                resource.name(),
                resource.kind
            )?;
        }
    }
    Ok(())
}

fn follow(out: &mut impl Write, log: &Path, timeout: Option<u64>) -> Result<ExitCode> {
    let started = std::time::Instant::now();
    let (mut told, mut silent) = (0, false);
    writeln!(out, "{} を見ています", log.display())?;
    loop {
        let progress = match std::fs::read_to_string(log) {
            Ok(text) => Progress::parse(&text),
            // Written once the apply starts.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Progress::default(),
            Err(error) => {
                return Err(error).with_context(|| format!("{} を読めません", log.display()));
            }
        };
        // A new run in the same file starts from its beginning.
        if progress.events.len() < told {
            told = 0;
        }
        for event in &progress.events[told..] {
            writeln!(out, "{}  {}", status::clock(event.at), event.text)?;
        }
        told = progress.events.len();
        match progress.outcome {
            Outcome::Done => return Ok(ExitCode::SUCCESS),
            Outcome::Failed => {
                writeln!(out, "\n適用は途中で失敗しました。終わったものと残ったもの:")?;
                for (_, step) in &progress.steps {
                    writeln!(
                        out,
                        "  {} {}（{}）",
                        status::mark(step.state),
                        step.title,
                        step.detail
                    )?;
                }
                return Ok(ExitCode::from(2));
            }
            Outcome::Waiting | Outcome::Running => {}
        }
        let now_silent = progress.is_silent(Timestamp::now());
        if now_silent && !silent {
            writeln!(
                out,
                "ログが途切れています。適用が止まったのか続いているのかは分かりません。実行した端末を確かめてください。"
            )?;
        }
        silent = now_silent;
        if timeout.is_some_and(|limit| started.elapsed() >= Duration::from_secs(limit)) {
            bail!("時間内に終わりませんでした");
        }
        out.flush()?;
        std::thread::sleep(Duration::from_secs(1));
    }
}
