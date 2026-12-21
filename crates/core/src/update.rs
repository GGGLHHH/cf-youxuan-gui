//! 新版本:版本号比较、按名字找附件和它的签名。

use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// `主.次.修订` 三段的版本号;接受前面带 `v` 的标签写法。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// 不是 `1.2.3` 这样的版本号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidVersion(pub String);

impl fmt::Display for InvalidVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "看不懂的版本号：{}", self.0)
    }
}

impl Error for InvalidVersion {}

impl FromStr for Version {
    type Err = InvalidVersion;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidVersion(text.to_owned());
        let trimmed = text.trim();
        let bare = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let parts: Vec<u32> = bare
            .split('.')
            .map(|part| part.parse().map_err(|_| invalid()))
            .collect::<Result<_, _>>()?;
        let [major, minor, patch] = parts[..] else {
            return Err(invalid());
        };
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 发布里的一个附件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
}

/// 一次发布:版本号、网页和附件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub page: String,
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    /// 名字以 `suffix` 结尾的附件,和同名加 `.sig` 的签名。缺一个就是 `None`。
    #[must_use]
    pub fn asset_with_signature(&self, suffix: &str) -> Option<(&ReleaseAsset, &ReleaseAsset)> {
        let asset = self
            .assets
            .iter()
            .find(|asset| asset.name.ends_with(suffix))?;
        let signature_name = format!("{}.sig", asset.name);
        let signature = self
            .assets
            .iter()
            .find(|candidate| candidate.name == signature_name)?;
        Some((asset, signature))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("v0.99.99"));
        assert_eq!(version("v0.1.0"), version("0.1.0"));
        assert_eq!(version("0.1.0").to_string(), "0.1.0");
    }

    #[test]
    fn odd_versions_are_rejected() {
        for text in ["", "v1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-beta"] {
            assert!(text.parse::<Version>().is_err(), "{text}");
        }
    }

    #[test]
    fn asset_needs_its_signature() {
        let asset = |name: &str| ReleaseAsset {
            name: name.to_owned(),
            url: format!("https://example.com/{name}"),
        };
        let mut release = Release {
            version: version("0.2.0"),
            page: String::new(),
            assets: vec![
                asset("app-0.2.0-windows-x64.exe"),
                asset("app-0.2.0-macos.dmg"),
            ],
        };
        assert!(release.asset_with_signature("-windows-x64.exe").is_none());
        release.assets.push(asset("app-0.2.0-windows-x64.exe.sig"));
        let (found, signature) = release.asset_with_signature("-windows-x64.exe").unwrap();
        assert_eq!(found.name, "app-0.2.0-windows-x64.exe");
        assert_eq!(signature.name, "app-0.2.0-windows-x64.exe.sig");
    }
}
