use std::error::Error;
use std::fmt::{self, Write as _};
use std::str::FromStr;

use crate::host_name::HostName;

/// 视频域名上一个能打开的文件:演练时用它比对内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaUrl {
    pub host: HostName,
    /// 已经百分号编码过的路径;只填了域名时为空,准备时自动找或放一个演练文件。
    pub path: Option<String>,
}

/// 不是一个能用的文件网址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidMediaUrl(pub String);

impl fmt::Display for InvalidMediaUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "要填视频域名，或 https:// 开头的文件网址：{}", self.0)
    }
}

impl Error for InvalidMediaUrl {}

impl FromStr for MediaUrl {
    type Err = InvalidMediaUrl;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidMediaUrl(text.trim().to_owned());
        let trimmed = text.trim();
        let rest = match trimmed.get(..8) {
            Some(scheme) if scheme.eq_ignore_ascii_case("https://") => &trimmed[8..],
            _ if trimmed.contains("://") => return Err(invalid()),
            _ => trimmed,
        };
        let (authority, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let path = tail.split(['?', '#']).next().unwrap_or_default();
        let host: HostName = authority.parse().map_err(|_| invalid())?;
        Ok(Self {
            host,
            path: (!path.is_empty() && path != "/").then(|| encode_path(path)),
        })
    }
}

/// 和浏览器一样编码路径;已经编码过的 `%xx` 保留。
fn encode_path(path: &str) -> String {
    const SAFE: &str = "/%:@!$&'()*+,;=-._~";
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || SAFE.as_bytes().contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_host_and_encoded_path() {
        let url: MediaUrl = "https://M.example.com/a/b c.ts?x=1".parse().unwrap();
        assert_eq!(url.host.as_str(), "m.example.com");
        assert_eq!(url.path.as_deref(), Some("/a/b%20c.ts"));
        for text in ["m.example.com", "https://m.example.com/"] {
            let url: MediaUrl = text.parse().unwrap();
            assert_eq!(url.path, None, "{text}");
        }
    }

    #[test]
    fn needs_https_or_a_bare_domain() {
        for text in ["http://m.example.com/a.ts", "ftp://m.example.com", ""] {
            let result: Result<MediaUrl, _> = text.parse();
            assert!(result.is_err(), "{text}");
        }
    }
}
