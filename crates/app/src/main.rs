//! Cloudflare 单域名优选工具的桌面界面。这里是组合根:读设置、开窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui_ui;
mod help_text;
mod host_row;
mod job;
mod main_view;
mod server_panels;
mod settings_view;

use gpui_kit::{
    AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use std::env;
use std::path::Path;

use gpui_kit::assets::Assets;
use yx_adapters::FileStateStore;

use crate::main_view::MainView;

fn main() {
    yx_adapters::clean_leftovers();
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        // 测试时用 CF_YOUXUAN_DATA 指定一个临时文件夹,不碰真正的设置
        let store = env::var_os("CF_YOUXUAN_DATA")
            .map_or_else(FileStateStore::in_app_data, |folder| {
                FileStateStore::in_folder(Path::new(&folder))
            });
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Cloudflare 优选工具".into()),
                ..TitlebarOptions::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1280.), px(860.)),
                cx,
            ))),
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| MainView::new(store, window, cx))
        })
        .detach_and_log_err(cx);
    });
}
