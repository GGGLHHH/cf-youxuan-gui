use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// 反向代理要转去的地址,规整成 `http://主机:端口` 的样子。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyAddress(String);

/// 不是一个能用的反代地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidProxyAddress(pub String);

impl fmt::Display for InvalidProxyAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for InvalidProxyAddress {}

impl ProxyAddress {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProxyAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `127.0.0.1:3000` → `http://127.0.0.1:3000`;只接受 http / https。
impl FromStr for ProxyAddress {
    type Err = InvalidProxyAddress;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid =
            |reason: &str| InvalidProxyAddress(format!("反代地址{reason}：{}", text.trim()));
        let raw = text.trim();
        if raw.is_empty() || raw.contains(char::is_whitespace) {
            return Err(invalid("不对"));
        }
        let with_scheme = if raw.contains("://") {
            raw.to_owned()
        } else {
            format!("http://{raw}")
        };
        let (scheme, rest) = with_scheme.split_once("://").unwrap_or(("http", raw));
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(invalid("只支持 http:// 或 https://"));
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(']') || host.ends_with(']') => (host, Some(port)),
            _ => (authority, None),
        };
        if host.is_empty() {
            return Err(invalid("缺少主机名"));
        }
        let host = host.to_ascii_lowercase();
        match port {
            None => Ok(Self(format!("{scheme}://{host}{path}"))),
            Some(port) => {
                let number: u16 = port
                    .parse()
                    .map_err(|_| invalid("的端口要是 1~65535 的数字"))?;
                if number == 0 {
                    return Err(invalid("的端口要是 1~65535 的数字"));
                }
                Ok(Self(format!("{scheme}://{host}:{number}{path}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_scheme_and_checks_the_port() {
        let address: ProxyAddress = "127.0.0.1:3000".parse().unwrap();
        assert_eq!(address.as_str(), "http://127.0.0.1:3000");
        let address: ProxyAddress = "https://App:8443/api".parse().unwrap();
        assert_eq!(address.as_str(), "https://app:8443/api");
        for text in ["", "ftp://a:1", "a:0", "a:99999", "a b:1", ":80"] {
            let result: Result<ProxyAddress, _> = text.parse();
            assert!(result.is_err(), "{text}");
        }
    }
}
