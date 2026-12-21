use crate::record_type::RecordType;

/// 工具加的东西都带这个标记,清除时只删带标记的。
pub const MARK: &str = "优选工具";

/// 一条解析记录。`id` 只有从 Cloudflare 读出来的才有。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsRecord {
    pub id: Option<String>,
    pub kind: RecordType,
    pub name: String,
    pub content: String,
    pub proxied: bool,
    pub ttl: u32,
    pub comment: Option<String>,
}

impl DnsRecord {
    /// 工具新加的橙云记录(经过 Cloudflare 代理)。
    #[must_use]
    pub fn proxied(kind: RecordType, name: &str, content: &str) -> Self {
        Self {
            id: None,
            kind,
            name: name.to_owned(),
            content: content.to_owned(),
            proxied: true,
            ttl: 1,
            comment: Some(MARK.to_owned()),
        }
    }

    /// 工具新加的灰云记录(只做解析),TTL 60 秒,退回时生效快。
    #[must_use]
    pub fn dns_only(kind: RecordType, name: &str, content: &str) -> Self {
        Self {
            proxied: false,
            ttl: 60,
            ..Self::proxied(kind, name, content)
        }
    }

    /// 去掉 id,留下重新创建它需要的内容。
    #[must_use]
    pub fn without_id(&self) -> Self {
        Self {
            id: None,
            ..self.clone()
        }
    }

    /// 是不是工具加的。
    #[must_use]
    pub fn is_marked(&self) -> bool {
        self.comment.as_deref() == Some(MARK)
    }
}
