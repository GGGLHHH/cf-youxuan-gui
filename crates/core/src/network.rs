use std::error::Error;
use std::fmt;

use crate::probe::Probe;
use crate::record_type::RecordType;

/// 查不了解析(DNS 服务器都连不上)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkError(pub String);

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for NetworkError {}

/// 查解析、按指定地址访问网站。都不走系统 DNS:代理软件常把它改成假地址。
pub trait Network {
    /// `name` 的 `kind` 记录;查不到返回空列表。给了 `subnet` 就模拟从那个网段来查(分运营商的结果)。
    fn lookup(
        &self,
        name: &str,
        kind: &RecordType,
        subnet: Option<&str>,
    ) -> Result<Vec<String>, NetworkError>;

    /// 用 HTTPS 访问 `host` 的 `path`,连到 `address`(不给就自己解析);证书必须对 `host` 有效,不跟随跳转。
    fn probe(&self, host: &str, path: &str, address: Option<&str>) -> Probe;
}
