# cf-youxuan-gui

Cloudflare 单域名优选工具的桌面版(给非技术人员用)。Python 命令行版在 `D:/code/cf-youxuan`,逻辑以它为准,改动前先对照。

## 结构

- `crates/core`:领域类型、端口(trait)、用例 `PreferredLineService`、内存实现。只用标准库,不认识网络库和界面库(`tests/architecture.rs` 守着)。
- `crates/adapters`:端口的实现。Cloudflare 接口(ureq)、DoH 解析和按 IP 访问(rustls)、SSH(russh,私钥是粘贴的文本)、宝塔 / 1Panel、本机文件、系统凭据管理器。
- `crates/app`:gpui-kit 界面和组合根。后台任务在单独线程里跑,通过 `GuiUi` 把进度和提问发给界面。
- `packaging/`:图标、Windows 资源、macOS 打 DMG 的脚本;`.github/workflows/package.yml` 在 GitHub 的 Mac 和 Windows 机器上打包。

## 命令

- `cargo test --workspace`、`just lint`
- 界面自动化:`cargo build -p cf-youxuan --features driver`,再用 `GPUI_KIT_DRIVER=stdin` 喂命令(Windows 上不支持截图,用 PrintWindow);`CF_YOUXUAN_DATA` 指定临时设置文件夹,别碰真正的设置。

## 代码风格

遵循 Google Rust 风格指南,写法和判断标准见 rust-style skill(https://github.com/GGGLHHH/rust-style-kit)。本项目是应用。
架构按 rust-hexagonal skill。每个改动过 `just lint`;lint 配置由 rust-style-kit 生成,标记里的内容不手改。

### 例外

- `crates/adapters/src/app_settings.rs` 的 `AppSettings` 等带 `Serialize`:它们是本机设置文件的格式,不是领域类型。
- 界面文字用全角标点;日志里的英文报错原样保留。
