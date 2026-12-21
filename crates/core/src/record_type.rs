use std::convert::Infallible;
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

/// 解析记录的类型。Cloudflare 上还有别的类型(MX、SRV …),原样记在 [`RecordType::Other`] 里。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordType {
    A,
    Aaaa,
    Cname,
    Txt,
    Other(String),
}

impl RecordType {
    /// Cloudflare 和 DNS 查询里用的写法。
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
            Self::Cname => "CNAME",
            Self::Txt => "TXT",
            Self::Other(name) => name,
        }
    }

    /// 决定访问走向的三种:A、AAAA、CNAME。
    #[must_use]
    pub fn is_address(&self) -> bool {
        matches!(self, Self::A | Self::Aaaa | Self::Cname)
    }

    /// DNS 报文里的类型编号;没有编号的返回 `None`。
    #[must_use]
    pub fn code(&self) -> Option<u16> {
        match self {
            Self::A => Some(1),
            Self::Cname => Some(5),
            Self::Txt => Some(16),
            Self::Aaaa => Some(28),
            Self::Other(_) => None,
        }
    }

    /// 一个源站地址该用哪种记录:IP 用 A / AAAA,域名用 CNAME。
    #[must_use]
    pub fn for_address(address: &str) -> Self {
        let ip: Result<IpAddr, _> = address.parse();
        match ip {
            Ok(IpAddr::V4(_)) => Self::A,
            Ok(IpAddr::V6(_)) => Self::Aaaa,
            Err(_) => Self::Cname,
        }
    }
}

impl FromStr for RecordType {
    type Err = Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text.to_ascii_uppercase().as_str() {
            "A" => Self::A,
            "AAAA" => Self::Aaaa,
            "CNAME" => Self::Cname,
            "TXT" => Self::Txt,
            other => Self::Other(other.to_owned()),
        })
    }
}

impl fmt::Display for RecordType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
