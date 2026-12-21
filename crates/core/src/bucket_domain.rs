/// 绑在 R2 桶上的一个自定义域名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketDomain {
    pub domain: String,
    /// R2 给的各项状态(所有权、证书 …)。
    pub statuses: Vec<String>,
}

impl BucketDomain {
    /// 每一项都是 active。
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.statuses.is_empty() && self.statuses.iter().all(|status| status == "active")
    }
}
