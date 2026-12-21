//! 从 GitHub Releases 查新版本、下载、验签,再把正在用的程序换成新的。

use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fmt, fs, io};

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;
use ureq::Agent;
use yx_core::{Release, ReleaseAsset, Version};

const LATEST: &str = "https://api.github.com/repos/GGGLHHH/cf-youxuan-gui/releases/latest";

/// 发布时签附件的 Ed25519 公钥(`packaging/update-public-key.pem` 的原始 32 字节)。
/// 私钥只在 GitHub 的 `UPDATE_SIGNING_KEY` 里;换钥匙要同时改这里。
const PUBLIC_KEY: &str = "2e2aa0f39399ba728863f074bbd73c677b9927cb8e5cf8eaa3ee3c8b2a8d436f";

/// 附件最大多少字节;正常的安装包四五十 MB。
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

#[cfg(windows)]
const ASSET_SUFFIX: Option<&str> = Some("-windows-x64.exe");
#[cfg(target_os = "macos")]
const ASSET_SUFFIX: Option<&str> = Some("-macos-universal.app.zip");
#[cfg(not(any(windows, target_os = "macos")))]
const ASSET_SUFFIX: Option<&str> = None;

/// 换下来的旧程序和下载的半成品放在这里,下次启动时删掉。
#[cfg(target_os = "macos")]
const STAGING: &str = ".cf-youxuan-update";

/// 升级出的错,已经是给人看的话。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateError(pub String);

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for UpdateError {}

fn fail(message: impl Into<String>) -> UpdateError {
    UpdateError(message.into())
}

/// GitHub Releases 上的新版本。
#[derive(Clone, Debug)]
pub struct GithubUpdates {
    agent: Agent,
    latest_url: String,
    public_key: Vec<u8>,
}

impl Default for GithubUpdates {
    fn default() -> Self {
        Self::new()
    }
}

impl GithubUpdates {
    #[must_use]
    pub fn new() -> Self {
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(600)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .user_agent("cf-youxuan-updater")
            .build()
            .into();
        let mut latest_url = LATEST.to_owned();
        let mut public_key = PUBLIC_KEY.to_owned();
        // 调试构建可以换成本机假的发布来演练;正式版只认 GitHub 和上面的公钥
        if cfg!(debug_assertions) {
            if let Ok(url) = env::var("CF_YOUXUAN_UPDATE_URL") {
                latest_url = url;
            }
            if let Ok(key) = env::var("CF_YOUXUAN_UPDATE_KEY") {
                public_key = key;
            }
        }
        Self {
            agent,
            latest_url,
            public_key: decode_hex(&public_key).unwrap_or_default(),
        }
    }

    /// 比 `current` 新、而且有本平台安装包的发布;没有就是 `None`。
    ///
    /// # Errors
    /// 网络不通、GitHub 限流或返回看不懂的内容。
    pub fn newer_than(&self, current: &str) -> Result<Option<Release>, UpdateError> {
        let Some(suffix) = ASSET_SUFFIX else {
            return Ok(None);
        };
        let current: Version = current.parse().map_err(|error| fail(format!("{error}")))?;
        let Some(release) = self.latest()? else {
            return Ok(None);
        };
        let usable = release.version > current && release.asset_with_signature(suffix).is_some();
        Ok(usable.then_some(release))
    }

    fn latest(&self) -> Result<Option<Release>, UpdateError> {
        let mut response = self
            .agent
            .get(&self.latest_url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|error| fail(format!("查新版本失败：{error}")))?;
        let status = response.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(fail(format!("查新版本失败：GitHub 返回 {status}")));
        }
        let body: Value = response
            .body_mut()
            .read_json()
            .map_err(|error| fail(format!("查新版本失败：{error}")))?;
        parse_release(&body).map(Some)
    }

    /// 下载本平台的安装包并验签。
    ///
    /// # Errors
    /// 下载失败,或签名对不上(文件被换过、下载不完整)。
    pub fn download(&self, release: &Release) -> Result<Vec<u8>, UpdateError> {
        let suffix = ASSET_SUFFIX.ok_or_else(|| fail("这个系统不支持自动升级"))?;
        let (asset, signature) = release
            .asset_with_signature(suffix)
            .ok_or_else(|| fail("这次发布没有本系统的安装包"))?;
        let bytes = self.fetch(&asset.url)?;
        let signature = self.fetch(&signature.url)?;
        UnparsedPublicKey::new(&ED25519, &self.public_key)
            .verify(&bytes, &signature)
            .map_err(|_| fail("安装包签名对不上，没有安装。请到发布页手动下载"))?;
        Ok(bytes)
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        let mut response = self
            .agent
            .get(url)
            .header("Accept", "application/octet-stream")
            .call()
            .map_err(|error| fail(format!("下载失败：{error}")))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(fail(format!("下载失败：返回 {status}")));
        }
        response
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD)
            .read_to_vec()
            .map_err(|error| fail(format!("下载失败：{error}")))
    }
}

fn parse_release(body: &Value) -> Result<Release, UpdateError> {
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    let tag = text(body, "tag_name");
    let version: Version = tag
        .parse()
        .map_err(|_| fail(format!("看不懂最新发布的版本号：{tag}")))?;
    let assets = body["assets"]
        .as_array()
        .map(|assets| {
            assets
                .iter()
                .map(|asset| ReleaseAsset {
                    name: text(asset, "name"),
                    url: text(asset, "browser_download_url"),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release {
        version,
        page: text(body, "html_url"),
        assets,
    })
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

/// 把正在用的程序换成 `bytes`,返回重启时要打开的路径。
///
/// # Errors
/// 没有写权限、程序不在可以替换的位置。
pub fn install(bytes: &[u8]) -> Result<PathBuf, UpdateError> {
    let exe = env::current_exe().map_err(|error| fail(format!("找不到程序自己：{error}")))?;
    install_at(&exe, bytes)
}

/// 删掉上次升级留下的旧程序。启动时调一次,出错不要紧。
pub fn clean_leftovers() {
    if let Ok(exe) = env::current_exe() {
        for path in leftovers(&exe) {
            let _ = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn leftovers(exe: &Path) -> Vec<PathBuf> {
    vec![exe.with_extension("old"), exe.with_extension("new")]
}

/// Windows 允许给正在运行的 exe 改名:先把自己改成 `.old`,新的放回原名。
#[cfg(not(target_os = "macos"))]
fn install_at(exe: &Path, bytes: &[u8]) -> Result<PathBuf, UpdateError> {
    let written = exe.with_extension("new");
    let old = exe.with_extension("old");
    let denied = |error: io::Error| {
        fail(format!(
            "替换不了 {}：{error}。请把软件放到有写权限的文件夹，或到发布页手动下载",
            exe.display()
        ))
    };
    fs::write(&written, bytes).map_err(denied)?;
    let _ = fs::remove_file(&old);
    if let Err(error) = fs::rename(exe, &old) {
        let _ = fs::remove_file(&written);
        return Err(denied(error));
    }
    if let Err(error) = fs::rename(&written, exe) {
        let _ = fs::rename(&old, exe);
        return Err(denied(error));
    }
    Ok(exe.to_path_buf())
}

#[cfg(target_os = "macos")]
fn bundle_of(exe: &Path) -> Option<&Path> {
    exe.ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
}

#[cfg(target_os = "macos")]
fn leftovers(exe: &Path) -> Vec<PathBuf> {
    bundle_of(exe)
        .and_then(Path::parent)
        .map(|folder| vec![folder.join(STAGING)])
        .unwrap_or_default()
}

/// 在 .app 旁边解压新版,再把旧的挪开、新的挪进来;同一个磁盘上改名不会只做一半。
#[cfg(target_os = "macos")]
fn install_at(exe: &Path, bytes: &[u8]) -> Result<PathBuf, UpdateError> {
    use std::process::Command;

    let bundle = bundle_of(exe).ok_or_else(|| fail("不是从 .app 打开的，没法自动升级"))?;
    if bundle.starts_with("/Volumes") {
        return Err(fail(
            "软件是直接从安装盘里打开的。先把它拖进「应用程序」，从那里打开再升级",
        ));
    }
    let folder = bundle
        .parent()
        .ok_or_else(|| fail("找不到软件所在的文件夹"))?;
    let staging = folder.join(STAGING);
    let denied = |error: io::Error| {
        fail(format!(
            "替换不了 {}：{error}。请到发布页手动下载",
            bundle.display()
        ))
    };
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(denied)?;
    let archive = staging.join("update.zip");
    fs::write(&archive, bytes).map_err(denied)?;
    let unpacked = staging.join("new");
    let status = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(&archive)
        .arg(&unpacked)
        .status()
        .map_err(denied)?;
    if !status.success() {
        return Err(fail("解压安装包失败"));
    }
    let new_bundle = fs::read_dir(&unpacked)
        .map_err(denied)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .ok_or_else(|| fail("安装包里没有 .app"))?;
    let old = staging.join("old.app");
    fs::rename(bundle, &old).map_err(denied)?;
    if let Err(error) = fs::rename(&new_bundle, bundle) {
        let _ = fs::rename(&old, bundle);
        return Err(denied(error));
    }
    Ok(bundle.to_path_buf())
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_os = "macos"))]
    use std::process;

    use serde_json::json;

    use super::*;

    #[test]
    fn release_json_is_read() {
        let body = json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/o/r/releases/tag/v0.2.0",
            "assets": [
                {"name": "a-0.2.0-windows-x64.exe", "browser_download_url": "https://x/a.exe"},
                {"name": "a-0.2.0-windows-x64.exe.sig", "browser_download_url": "https://x/a.exe.sig"}
            ]
        });
        let release = parse_release(&body).unwrap();
        assert_eq!(release.version.to_string(), "0.2.0");
        assert_eq!(release.assets.len(), 2);
        assert!(release.asset_with_signature("-windows-x64.exe").is_some());
    }

    #[test]
    fn public_key_is_32_bytes() {
        assert_eq!(decode_hex(PUBLIC_KEY).map(|key| key.len()), Some(32));
        assert_eq!(decode_hex("0g"), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn install_swaps_the_file_and_keeps_the_old_one_for_cleanup() {
        let folder = env::temp_dir().join(format!("yx-install-{}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("app.exe");
        fs::write(&exe, b"old").unwrap();
        assert_eq!(install_at(&exe, b"new").unwrap(), exe);
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(exe.with_extension("old")).unwrap(), b"old");
        fs::remove_dir_all(&folder).unwrap();
    }
}
