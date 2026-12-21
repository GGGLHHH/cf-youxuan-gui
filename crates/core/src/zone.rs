/// Cloudflare 上的一个域名(区域)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub account_id: String,
    /// active 是已生效;pending 是 NS 还没切过来。
    pub status: String,
}

impl Zone {
    /// `host` 是这个区域本身或它下面的子域名。
    #[must_use]
    pub fn contains(&self, host: &str) -> bool {
        host == self.name || host.ends_with(&format!(".{}", self.name))
    }

    /// `host` 去掉区域名后的部分:`www.example.com` → `www`;不在区域里的原样返回。
    #[must_use]
    pub fn label_of<'a>(&self, host: &'a str) -> &'a str {
        host.strip_suffix(&format!(".{}", self.name))
            .unwrap_or(host)
    }

    /// 只比区域多一级的子域名,如 `www.example.com`。
    #[must_use]
    pub fn is_direct_child(&self, host: &str) -> bool {
        self.contains(host) && host != self.name && !self.label_of(host).contains('.')
    }
}
