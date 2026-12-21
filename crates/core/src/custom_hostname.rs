/// 自定义主机名(Cloudflare for SaaS):让一个灰云域名也能用 Cloudflare 的证书和回源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomHostname {
    pub id: String,
    pub hostname: String,
    /// 回源域名;没设的用回退源。
    pub origin: Option<String>,
    pub status: String,
    pub ssl_status: String,
    /// 自动验证没通过时,要加的那条 TXT。
    pub ownership: Option<OwnershipCheck>,
}

impl CustomHostname {
    /// 主机名和证书都已生效。
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.status == "active" && self.ssl_status == "active"
    }
}

/// 所有权验证要加的 TXT 记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnershipCheck {
    pub name: String,
    pub value: String,
}

/// 自定义主机名的回退源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackOrigin {
    pub origin: String,
    pub status: String,
}
