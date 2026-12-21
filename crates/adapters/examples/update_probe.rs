//! 演练升级:查新版本、下载验签、替换自己。
//! 用法:`update_probe <当前版本>`;调试构建可用 CF_YOUXUAN_UPDATE_URL 指向本机假的发布。

use std::env;

use yx_adapters::{GithubUpdates, install};

fn main() {
    let current = env::args().nth(1).unwrap_or_else(|| "0.0.0".to_owned());
    let updates = GithubUpdates::new();
    match updates.newer_than(&current) {
        Ok(None) => println!("没有比 {current} 新的版本"),
        Ok(Some(release)) => {
            println!("新版本 {}：{}", release.version, release.page);
            let result = updates.download(&release).and_then(|bytes| {
                println!("下载并验签通过：{} 字节", bytes.len());
                install(&bytes)
            });
            match result {
                Ok(path) => println!("已替换 {}", path.display()),
                Err(error) => println!("失败：{error}"),
            }
        }
        Err(error) => println!("查询失败：{error}"),
    }
}
