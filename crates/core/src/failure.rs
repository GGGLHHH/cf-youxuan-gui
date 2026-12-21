use std::error::Error;
use std::fmt;

use crate::cloudflare_api::CloudflareError;
use crate::network::NetworkError;
use crate::panel::PanelError;
use crate::state_store::StoreError;

/// 一个域名做不下去的原因,文字就是给用户看的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Stopped(String),
    Cloudflare(CloudflareError),
    Panel(PanelError),
    Network(NetworkError),
    Store(StoreError),
    Cancelled,
}

impl Failure {
    #[must_use]
    pub fn stopped(reason: &str) -> Self {
        Self::Stopped(reason.to_owned())
    }

    /// 网络抖动这类,等一会儿再试可能就好了。
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Network(_) => true,
            Self::Cloudflare(error) => !error.is_rejected(),
            Self::Stopped(_) | Self::Panel(_) | Self::Store(_) | Self::Cancelled => false,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped(reason) => f.write_str(reason),
            Self::Cloudflare(error) => write!(f, "Cloudflare 报错：{error}"),
            Self::Panel(error) => error.fmt(f),
            Self::Network(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
            Self::Cancelled => f.write_str("已取消"),
        }
    }
}

impl Error for Failure {}

impl From<CloudflareError> for Failure {
    fn from(error: CloudflareError) -> Self {
        Self::Cloudflare(error)
    }
}

impl From<PanelError> for Failure {
    fn from(error: PanelError) -> Self {
        Self::Panel(error)
    }
}

impl From<NetworkError> for Failure {
    fn from(error: NetworkError) -> Self {
        Self::Network(error)
    }
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
