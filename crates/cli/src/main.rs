//! `bicuspid`, the command line face of Bicuspid for terminals and CI.

mod doctor;
mod status;
mod terraform;

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use bicuspid_core::{
    assess::Verdict,
    collect::{Change, Reader, Snapshot},
    config::{self, Config},
    exec::Tools,
    recording::Recorder,
    report,
    review::Review,
    watch::{Gap, StepState, Watch},
};
use clap::{Args, Parser, Subcommand, ValueEnum};

/// Kubernetes のリリースの「いま」「変更で何が起きるか」「適用中の動き」を見る道具。クラスタは変更しません。
#[derive(Parser)]
#[command(name = "bicuspid", version, about, disable_help_subcommand = true)]
struct Cli {
    /// 設定ファイル。省略すると、今のフォルダから上へ bicuspid.toml を探します
    #[arg(long, global = true, env = "BICUSPID_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 今の状態を表示する
    Status(Place),
    /// 変更で何が起きるかを確かめる（終了コード: 0 適用できる, 2 停止, 3 人の確認が必要, 1 確かめられない）
    Check(Check),
    /// 適用中の動きを追う（終了コード: 0 確認どおりに終わった, 3 終わったが確かめることがある, 1 終わらない）
    Watch {
        #[command(flatten)]
        place: Place,
        /// bicuspid check --save で保存した確認。進み具合も表示します
        #[arg(long)]
        review: Option<PathBuf>,
        /// 見た様子をファイルに記録する。アプリで再生できます
        #[arg(long)]
        save: Option<PathBuf>,
        /// 確認した変更が終わるか、この秒数が過ぎたら終わる
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Terraform の現状・変更・適用中の動きを見る
    #[command(subcommand)]
    Tf(terraform::Command),
    /// 必要なコマンド・接続・権限を調べる
    Doctor(Place),
    /// 設定ファイル bicuspid.toml のひな形を作る
    Init,
}

#[derive(Args)]
struct Place {
    /// 環境の名前。設定に 1 つしかなければ省略できます
    #[arg(short, long)]
    env: Option<String>,
}

#[derive(Args)]
struct Check {
    #[command(flatten)]
    place: Place,
    /// 設定の values の代わりに使うファイル（複数可、後のものが優先）
    #[arg(short = 'f', long = "values")]
    values: Vec<PathBuf>,
    /// Terraform の plan の中の helm_release を確かめる。値を省くと設定の plan を使います
    #[arg(long, num_args = 0..=1, conflicts_with_all = ["values", "set", "chart"])]
    plan: Option<Option<PathBuf>>,
    /// helm の --set と同じ
    #[arg(long = "set")]
    set: Vec<String>,
    /// 設定のチャートの代わりに使うフォルダ
    #[arg(long)]
    chart: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t)]
    format: Format,
    /// 確認の元になった情報を保存する。アプリで開くか watch --review に渡せます
    #[arg(long)]
    save: Option<PathBuf>,
    /// 保存した確認を、クラスタにつながずに開く
    #[arg(long, conflicts_with_all = ["values", "set", "chart", "save", "env"])]
    snapshot: Option<PathBuf>,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum Format {
    #[default]
    Text,
    Json,
    Markdown,
    Html,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            // A reader that left, such as `head`, is not an error.
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
            {
                return ExitCode::SUCCESS;
            }
            eprintln!("エラー: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let load = || -> Result<Config> { Config::load(&config_path(cli.config.as_deref())?) };
    let mut out = std::io::stdout().lock();
    match cli.command {
        Command::Init => {
            let path = Path::new(config::FILE_NAME);
            let mut file = std::fs::File::create_new(path).with_context(|| {
                format!(
                    "{} を作れません（すでにある場合は消しません）",
                    path.display()
                )
            })?;
            file.write_all(config::TEMPLATE.as_bytes())?;
            writeln!(
                out,
                "{} を作りました。context と values を書き換えて、bicuspid doctor で確かめてください。",
                path.display()
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Doctor(place) => {
            let config = load()?;
            doctor::run(
                &mut out,
                &Tools::discover(),
                config.environment(place.env.as_deref())?,
            )
        }
        Command::Status(place) => {
            let config = load()?;
            let environment = config.environment(place.env.as_deref())?;
            let live = Reader {
                tools: &Tools::discover(),
                environment,
            }
            .live()?;
            status::print(&mut out, environment.title(), &live)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Check(check) => {
            let snapshot = match &check.snapshot {
                Some(path) => open(path)?,
                None => {
                    let config = load()?;
                    let environment = config.environment(check.place.env.as_deref())?;
                    let change = match (&check.plan, Change::from(environment)) {
                        (Some(plan), _) => Change::from_plan(environment, plan.as_deref())?,
                        (None, Change::Upgrade { chart, values, .. }) => Change::Upgrade {
                            chart: check
                                .chart
                                .as_ref()
                                .map(std::path::absolute)
                                .transpose()?
                                .unwrap_or(chart),
                            values: if check.values.is_empty() {
                                values
                            } else {
                                check
                                    .values
                                    .iter()
                                    .map(std::path::absolute)
                                    .collect::<Result<_, _>>()?
                            },
                            set: check.set.clone(),
                        },
                        (None, other) => other,
                    };
                    Reader {
                        tools: &Tools::discover(),
                        environment,
                    }
                    .review(&change)?
                }
            };
            let review = snapshot.review();
            if let Some(path) = &check.save {
                save(path, &serde_json::to_string(&snapshot)?)?;
            }
            show(&mut out, &review, check.format)
        }
        Command::Tf(command) => {
            let config = load()?;
            terraform::run(&mut out, &Tools::discover(), &config, command)
        }
        Command::Watch {
            place,
            review,
            save,
            timeout,
        } => {
            let config = load()?;
            let environment = config.environment(place.env.as_deref())?;
            let review = review.as_deref().map(open).transpose()?;
            if let Some(review) = &review {
                ensure!(
                    review.place.context == environment.context
                        && review.place.namespace == environment.namespace
                        && review.place.release == environment.release,
                    "この確認は {} のものです。{} には使えません",
                    review.place.title,
                    environment.title()
                );
            }
            let recorder = save
                .map(|path| Recorder::create(&path, review.as_ref()))
                .transpose()?;
            follow(
                &mut out,
                &Reader {
                    tools: &Tools::discover(),
                    environment,
                },
                review.as_ref(),
                recorder,
                timeout,
            )
        }
    }
}

fn show(out: &mut impl Write, review: &Review, format: Format) -> Result<ExitCode> {
    let text = match format {
        Format::Text => report::text(review),
        Format::Json => serde_json::to_string_pretty(review)? + "\n",
        Format::Markdown => report::markdown(review, None),
        Format::Html => report::html(review, None),
    };
    out.write_all(text.as_bytes())?;
    Ok(ExitCode::from(match review.verdict {
        Verdict::Clear | Verdict::NoChange => 0,
        Verdict::Stop => 2,
        Verdict::Review => 3,
    }))
}

fn config_path(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = given {
        return Ok(path.to_owned());
    }
    Config::find(&std::env::current_dir()?).context(
        "bicuspid.toml が見つかりません。bicuspid init で作るか、--config で指定してください",
    )
}

fn open(path: &Path) -> Result<Snapshot> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("{} を開けません", path.display()))?;
    Snapshot::parse(&text)
}

/// It holds no secret, but the shape of a production cluster is not for everyone.
fn save(path: &Path, text: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("{} に保存できません", path.display()))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

/// Seconds between two looks at the cluster.
const PAUSE: u64 = 2;

fn follow(
    out: &mut impl Write,
    reader: &Reader,
    review: Option<&Snapshot>,
    mut recorder: Option<Recorder>,
    timeout: Option<u64>,
) -> Result<ExitCode> {
    let started = std::time::Instant::now();
    let first = reader.live()?;
    if let Some(recorder) = &mut recorder {
        recorder.add(&first, true)?;
    }
    status::print(out, reader.environment.title(), &first)?;
    let mut watch = Watch::new(first, review);
    let mut shown = Vec::new();
    let mut lost = false;
    loop {
        let steps = watch.steps();
        if steps != shown {
            writeln!(out, "\n進み具合")?;
            for step in &steps {
                writeln!(
                    out,
                    "  {} {}（{}）",
                    status::mark(step.state),
                    step.title,
                    step.detail
                )?;
            }
            shown = steps;
        }
        if watch.is_finished() {
            if let Some(recorder) = recorder {
                recorder.finish("変更が終わったので、bicuspid watch が記録を終えました")?;
            }
            let doubtful = shown.iter().any(|step| step.state != StepState::Done);
            writeln!(
                out,
                "\n確認した変更が終わりました。{}",
                if doubtful {
                    "上の「!」と「?」を確かめてください。"
                } else {
                    ""
                }
            )?;
            return Ok(ExitCode::from(if doubtful { 3 } else { 0 }));
        }
        if timeout.is_some_and(|limit| started.elapsed() >= Duration::from_secs(limit)) {
            if let Some(recorder) = recorder {
                recorder
                    .finish("--timeout の時間が過ぎたので、bicuspid watch が記録を終えました")?;
            }
            if review.is_some() {
                bail!("時間内に終わりませんでした");
            }
            return Ok(ExitCode::SUCCESS);
        }
        out.flush()?;
        std::thread::sleep(Duration::from_secs(PAUSE));
        match reader.live() {
            Ok(now) => {
                if std::mem::take(&mut lost) {
                    writeln!(out, "再びつながりました")?;
                }
                if let Some(gap) = watch.missed(now.taken_at, PAUSE.cast_signed()) {
                    if let Some(recorder) = &mut recorder {
                        recorder.lose(&gap)?;
                    }
                    watch.lose(gap);
                }
                let events = watch.push(now);
                let eventful = !events.is_empty();
                for event in events {
                    writeln!(out, "{}  {}", status::clock(event.at), event.text)?;
                }
                if let Some(recorder) = &mut recorder {
                    recorder.add(&watch.last, eventful)?;
                }
            }
            Err(error) if !lost => {
                lost = true;
                let gap = Gap {
                    since: watch.last.taken_at,
                    reason: format!("{error:#}"),
                };
                if let Some(recorder) = &mut recorder {
                    recorder.lose(&gap)?;
                }
                watch.lose(gap);
                writeln!(out, "クラスタを読めません。つながるまで続けます: {error:#}")?;
            }
            Err(_) => {}
        }
    }
}
