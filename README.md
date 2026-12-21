# CF优选工具

Cloudflare 单域名优选的图形界面工具：把网页或 R2 视频的子域名切到优选线路，一键退回、一键清除。支持 Windows 和 macOS，面板支持 1Panel 和宝塔。

- 使用说明：[docs/使用说明.md](docs/使用说明.md)
- 下载：[Releases](../../releases)

## 从源码构建

需要 Rust（版本见 `rust-toolchain.toml`，rustup 会自动装）。

```sh
cargo run -p cf-youxuan            # 开发版
cargo build --release -p cf-youxuan
cargo test --workspace
```

macOS 的 DMG 用 `packaging/macos/make-dmg.sh` 打包（要在 Mac 上）。推 `v*` 标签会由 GitHub Actions 打包两个平台并建草稿 Release。

## 结构

六边形架构，按 [rust-style-kit](https://github.com/GGGLHHH/rust-style-kit) 的规范：

- `crates/core`：领域类型、端口和用例，只用标准库
- `crates/adapters`：Cloudflare API、DNS over HTTPS、1Panel / 宝塔、SSH、钥匙串、本地文件
- `crates/app`：gpui-kit 界面和组装

## 许可证

[MIT](LICENSE)
