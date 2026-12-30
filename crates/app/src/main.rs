mod app;
mod change;
mod draw;
mod estate;
mod icons;
mod live;
mod now;
mod pictures;
mod settings;
mod space;
mod stage;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use bicuspid_core::exec::Tools;
use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;

use app::{
    NewConfig, OpenConfig, OpenFile, Quit, Refresh, ShowChange, ShowDocs, ShowLive, ShowNow,
    ShowRecords, Start, ToggleMotion, Workspace,
};

const USAGE: &str = "使い方: bicuspid-app [--config bicuspid.toml] [記録または確認ファイル ...]";

fn arguments(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<Start, String> {
    let mut start = Start::default();
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--config") => match arguments.next() {
                Some(path) => start.config = Some(PathBuf::from(path)),
                None => return Err(USAGE.to_owned()),
            },
            // macOS adds one of these when an app is first opened from Finder.
            Some(text) if text.starts_with("-psn_") => {}
            Some(text) if text.starts_with('-') => return Err(USAGE.to_owned()),
            _ => start.files.push(PathBuf::from(argument)),
        }
    }
    Ok(start)
}

fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Bicuspid").items([
            MenuItem::action(concat!("バージョン ", env!("CARGO_PKG_VERSION")), NoAction)
                .disabled(true),
            MenuItem::separator(),
            MenuItem::action("Bicuspid を終了", Quit),
        ]),
        Menu::new("ファイル").items([
            MenuItem::action("設定を開く…", OpenConfig),
            MenuItem::action("設定を新しく作る…", NewConfig),
            MenuItem::separator(),
            MenuItem::action("記録・確認ファイルを開く…", OpenFile),
            MenuItem::action("記録フォルダを表示", ShowRecords),
        ]),
        Menu::new("表示").items([
            MenuItem::action("現状", ShowNow),
            MenuItem::action("変更", ShowChange),
            MenuItem::action("ライブ", ShowLive),
            MenuItem::separator(),
            MenuItem::action("いま読み直す", Refresh),
            MenuItem::action("図の動きを止める・動かす", ToggleMotion),
        ]),
        Menu::new("ヘルプ")
            .items([MenuItem::action("使い方の文書を表示", ShowDocs).disabled(docs().is_none())]),
    ]
}

/// Where scripts/package-macos.sh puts them.
fn docs() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let docs = program.parent()?.parent()?.join("Resources/docs");
    docs.is_dir().then_some(docs)
}

fn main() {
    let start = match arguments(std::env::args_os().skip(1)) {
        Ok(start) => start,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    gpui_kit::application()
        .with_assets(icons::Icons)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::sync_system_appearance(None, cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_action(|_: &ShowDocs, cx| {
                if let Some(docs) = docs() {
                    cx.reveal_path(&docs.join("tutorial.md"));
                }
            });
            app::bind_keys(cx);
            cx.set_menus(menus());
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1360.), px(900.)), cx)),
                window_min_size: Some(size(px(1080.), px(640.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window
                    .observe_window_appearance(|window, cx| {
                        Theme::sync_system_appearance(Some(window), cx)
                    })
                    .detach();
                // Asks the login shell, which can take a moment.
                let tools = cx.background_spawn(async { Tools::discover() });
                cx.new(|cx| Workspace::new(settings::Home::discover(), start, tools, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
