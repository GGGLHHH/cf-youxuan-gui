use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// 一个整理过的域名:小写、去掉协议路径端口、没有结尾的点。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HostName(String);

/// 不像域名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidHostName(pub String);

impl fmt::Display for InvalidHostName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "看不懂的域名：{}", self.0)
    }
}

impl Error for InvalidHostName {}

impl HostName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for HostName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 接受粘贴来的网址或域名:`https://WWW.Example.com/a`、`www.example.com:443` 都整理成 `www.example.com`。
impl FromStr for HostName {
    type Err = InvalidHostName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidHostName(text.trim().to_owned());
        let lower = text.trim().to_lowercase();
        let without_scheme = lower
            .split_once("://")
            .filter(|(scheme, _)| scheme.chars().all(|c| c.is_ascii_alphabetic()))
            .map_or(lower.as_str(), |(_, rest)| rest);
        let authority = without_scheme.split('/').next().unwrap_or_default();
        let host = authority
            .split(':')
            .next()
            .unwrap_or_default()
            .trim_end_matches('.');
        if !host.is_ascii() {
            return Err(InvalidHostName(format!(
                "{} （中文域名请先转成 xn-- 开头的写法）",
                text.trim()
            )));
        }
        if !is_valid(host) {
            return Err(invalid());
        }
        Ok(Self(host.to_owned()))
    }
}

fn is_valid(host: &str) -> bool {
    if !(4..=253).contains(&host.len()) {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let well_formed = labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    let top_level_starts_with_letter = labels
        .last()
        .and_then(|label| label.chars().next())
        .is_some_and(|c| c.is_ascii_alphabetic());
    well_formed && top_level_starts_with_letter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_pasted_addresses() {
        for text in [
            "https://WWW.Example.com/a?b",
            "www.example.com:443",
            " www.example.com. ",
        ] {
            let host: HostName = text.parse().unwrap();
            assert_eq!(host.as_str(), "www.example.com");
        }
    }

    #[test]
    fn rejects_what_is_not_a_domain() {
        for text in [
            "abc",
            "203.0.113.10",
            "a b.com",
            "-a.com",
            "*.example.com",
            "中文.com",
        ] {
            let result: Result<HostName, _> = text.parse();
            assert!(result.is_err(), "{text}");
        }
    }
}
